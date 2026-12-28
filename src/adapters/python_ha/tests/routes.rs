use super::super::*;
use super::*;
use crate::core::discovery::DiscoverySource;
use std::path::Path;

#[test]
fn detect_finds_home_assistant_markers() {
    let (_dir, empty) = write_repo(&[("README.md", "nothing here")]);
    assert!(!PythonHaAdapter.detect(&empty));

    let (_dir, components) = write_repo(&[(
        "homeassistant/components/api/__init__.py",
        "class FooView: pass\n",
    )]);
    assert!(PythonHaAdapter.detect(&components));

    let (_dir, imports) = write_repo(&[(
        "custom/view.py",
        "from homeassistant.core import HomeAssistant\nimport aiohttp\n",
    )]);
    assert!(PythonHaAdapter.detect(&imports));

    // Both imports are required for the Python heuristic.
    let (_dir, partial) = write_repo(&[(
        "custom/view.py",
        "from homeassistant.core import HomeAssistant\n",
    )]);
    assert!(!PythonHaAdapter.detect(&partial));

    let (_dir, pyproject) = write_repo(&[(
        "pyproject.toml",
        "[project]\ndependencies = [\"homeassistant==2024.1\"]\n",
    )]);
    assert!(PythonHaAdapter.detect(&pyproject));

    // Non-repository paths never detect.
    assert!(!PythonHaAdapter.detect(Path::new("/nonexistent/nasca-ha")));
}

#[test]
fn discovers_basic_api_view_with_get_and_post() {
    let (_dir, repo) = write_repo(&[("homeassistant/components/api/__init__.py", API_VIEW)]);
    let discovery = discover(&repo, &[]);

    assert!(discovery.schemas.is_empty(), "schemas are T3.9");
    assert!(
        discovery.exclusions.is_empty(),
        "{:?}",
        discovery.exclusions
    );
    assert_eq!(discovery.routes.len(), 2);

    let get = find_route(&discovery, Method::Get, "/api/");
    assert_eq!(get.transport, Transport::Http);
    assert_eq!(get.discovery_source, DiscoverySource::AdapterStatic);
    assert!(get.handler_citation.snippet.contains("async def get("));

    let post = find_route(&discovery, Method::Post, "/api/");
    assert!(post.handler_citation.snippet.contains("async def post("));

    assert_all_citations(&repo, &discovery);
    // The operation citation carries both the URL and the handler.
    assert!(get.operation_citation.snippet.contains("url = \"/api/\""));
    assert!(get.operation_citation.snippet.contains("async def get("));
}

#[test]
fn requires_auth_defaults_true_and_honors_explicit_false() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class DefaultAuthView(HomeAssistantView):
    url = "/api/default-auth"

    async def get(self, request):
        return self.json({})


class PublicAuthView(HomeAssistantView):
    url = "/api/public"
    name = "api:public"
    requires_auth = False

    async def get(self, request):
        return self.json({})
"#;
    let parsed = parse_file("views.py", source);
    assert_eq!(parsed.classes.len(), 2);
    assert_eq!(parsed.classes[0].requires_auth, None, "undeclared default");
    assert_eq!(
        parsed.classes[1].requires_auth,
        Some(false),
        "explicit False honored"
    );
    assert_eq!(parsed.classes[1].name_attr.as_deref(), Some("api:public"));
    let resolved = resolve_views(std::slice::from_ref(&parsed));
    assert!(resolved[0][0].requires_auth, "default resolves to True");
    assert!(!resolved[0][1].requires_auth, "explicit False resolves");
    assert_eq!(resolved[0][0].name_attr, None);
    assert_eq!(resolved[0][1].name_attr.as_deref(), Some("api:public"));
}

#[test]
fn dynamic_sentinel_does_not_canonicalize_to_placeholder() {
    assert_eq!(DYNAMIC_PATH, "/<dynamic-url>");
    assert_eq!(
        crate::adapters::canonical_route_path(DYNAMIC_PATH),
        "/<dynamic-url>"
    );
    assert_ne!(
        crate::adapters::canonical_route_path(DYNAMIC_PATH),
        crate::adapters::canonical_route_path("/{id}")
    );
}

#[test]
fn discovery_surfaces_security_hint_and_view_name() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class DefaultAuthView(HomeAssistantView):
    url = "/api/default-auth"

    async def get(self, request):
        return self.json({})


class PublicAuthView(HomeAssistantView):
    url = "/api/public"
    name = "api:public"
    requires_auth = False

    async def get(self, request):
        return self.json({})
"#;
    let (_dir, repo) = write_repo(&[("homeassistant/components/api/views.py", source)]);
    let discovery = discover(&repo, &[]);

    let default_auth = find_route(&discovery, Method::Get, "/api/default-auth");
    assert_eq!(
        default_auth.security,
        Some(SecurityHint {
            requires_auth: true
        })
    );
    assert_eq!(default_auth.view_name, None);

    let public = find_route(&discovery, Method::Get, "/api/public");
    assert_eq!(
        public.security,
        Some(SecurityHint {
            requires_auth: false
        })
    );
    assert_eq!(public.view_name.as_deref(), Some("api:public"));

    assert_all_citations(&repo, &discovery);
}

#[test]
fn extra_urls_list_and_tuple_multiline_produce_routes() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class HistoryView(HomeAssistantView):
    url = "/api/history/period"
    extra_urls = [
        "/api/history/period/{timestamp}",
        "/api/history/period/{timestamp}/extra",
    ]

    async def get(self, request):
        return self.json([])


class ConfigView(HomeAssistantView):
    url = "/api/config"
    extra_urls = (
        "/api/config/core/check_config",
    )

    async def post(self, request):
        return self.json({})
"#;
    let (_dir, repo) = write_repo(&[("components/views.py", source)]);
    let discovery = discover(&repo, &[]);
    let pairs: Vec<(Method, &str)> = discovery
        .routes
        .iter()
        .map(|route| (route.method, route.path.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            (Method::Get, "/api/history/period"),
            (Method::Get, "/api/history/period/{timestamp}"),
            (Method::Get, "/api/history/period/{timestamp}/extra"),
            (Method::Post, "/api/config"),
            (Method::Post, "/api/config/core/check_config"),
        ]
    );
    assert_all_citations(&repo, &discovery);
    // Extra-URL routes anchor on the list entry and the handler.
    let extra = find_route(&discovery, Method::Get, "/api/history/period/{timestamp}");
    assert!(extra.operation_citation.snippet.contains("extra_urls"));
    assert!(extra.operation_citation.snippet.contains("async def get("));
}

#[test]
fn websocket_views_and_handlers_classify_websocket() {
    let source = r#"from homeassistant.components.http import HomeAssistantView
from homeassistant.components.http.view import HomeAssistantWebSocketView


class WebsocketApiView(HomeAssistantView):
    url = "/api/websocket"

    async def get(self, request):
        return None


class SpecialSocketView(HomeAssistantWebSocketView):
    url = "/api/socket"

    async def get(self, request):
        return None


class HandlerSocketView(HomeAssistantView):
    url = "/api/socket-handler"

    async def websocket(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/websocket.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 2);
    for path in ["/api/websocket", "/api/socket"] {
        assert_eq!(
            find_route(&discovery, Method::Get, path).transport,
            Transport::Websocket,
            "{path}"
        );
    }
    assert_all_citations(&repo, &discovery);

    // A bare `websocket` handler maps to GET but the Python operation
    // anchor requires a `def get(` definition, so it fails closed.
    let exclusion = find_exclusion(&discovery, Method::Get, "/api/socket-handler");
    assert_eq!(exclusion.reason, REASON_OPERATION_ANCHOR);
}

#[test]
fn camera_proxy_is_http_binary() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class CameraProxyView(HomeAssistantView):
    url = "/api/camera_proxy/{entity_id}"
    name = "api:camera:proxy"
    requires_auth = False

    async def get(self, request, entity_id):
        return web.Response(body=image, content_type="image/jpeg")
"#;
    let (_dir, repo) = write_repo(&[("components/camera/__init__.py", source)]);
    let discovery = discover(&repo, &[]);
    let route = find_route(&discovery, Method::Get, "/api/camera_proxy/{entity_id}");
    assert_eq!(route.transport, Transport::Http);
    assert!(is_camera_proxy(route.path.as_str()));
    assert_all_citations(&repo, &discovery);
}

#[test]
fn include_globs_scope_components() {
    let api = API_VIEW.replace("/api/", "/api/api/");
    let light = API_VIEW
        .replace("ApiStatusView", "LightView")
        .replace("/api/", "/api/light/");
    let (_dir, repo) = write_repo(&[
        ("homeassistant/components/api/__init__.py", &api),
        ("homeassistant/components/light/__init__.py", &light),
    ]);
    let includes = [GlobPattern::new(
        "homeassistant/components/{api,history}/**",
    )];
    let discovery = discover(&repo, &includes);
    let paths: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/api/", "/api/api/"]);

    let all = discover(&repo, &[]);
    assert_eq!(all.routes.len(), 4, "without includes both components scan");
}

#[test]
fn skips_hidden_vendor_cache_and_target_directories() {
    let view = |url: &str| {
        format!(
            "from homeassistant.components.http import HomeAssistantView\n\n\nclass SomeView(HomeAssistantView):\n    url = \"{url}\"\n\n    async def get(self, request):\n        return None\n"
        )
    };
    let kept = view("/api/kept");
    let skipped = [
        ("homeassistant/components/api/__init__.py", kept),
        (".venv/lib/view.py", view("/api/venv")),
        (
            "homeassistant/components/api/.hidden/view.py",
            view("/api/hidden"),
        ),
        (
            "homeassistant/components/api/__pycache__/view.py",
            view("/api/cache"),
        ),
        (
            "homeassistant/components/api/node_modules/view.py",
            view("/api/node"),
        ),
        (
            "homeassistant/components/api/vendor/view.py",
            view("/api/vendor"),
        ),
        (
            "homeassistant/components/api/target/view.py",
            view("/api/target"),
        ),
    ];
    let files: Vec<(&str, &str)> = skipped
        .iter()
        .map(|(rel, content)| (*rel, content.as_str()))
        .collect();
    let (_dir, repo) = write_repo(&files);
    let discovery = discover(&repo, &[]);
    let paths: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/kept"]);
}

#[test]
fn multiline_class_and_method_declarations() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class MultilineView(
    HomeAssistantView,
    AuthMixin,
):
    url = "/api/multiline"
    name = "api:multiline"

    async def get(
        self,
        request: web.Request,
    ) -> web.Response:
        return self.json({})
"#;
    let (_dir, repo) = write_repo(&[("components/multiline.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1);
    let route = find_route(&discovery, Method::Get, "/api/multiline");
    assert_eq!(route.transport, Transport::Http);
    assert_eq!(
        route.handler_citation.end_line - route.handler_citation.start_line,
        3,
        "handler cites the whole multiline signature"
    );
    assert_all_citations(&repo, &discovery);
}

#[test]
fn span_cap_excludes_far_apart_path_and_method() {
    let mut source = String::from(
        "from homeassistant.components.http import HomeAssistantView\n\n\nclass FarView(HomeAssistantView):\n    url = \"/api/far\"\n",
    );
    for n in 0..20 {
        source.push_str(&format!("    # filler line {n}\n"));
    }
    source.push_str("\n    async def get(self, request):\n        return None\n");
    let (_dir, repo) = write_repo(&[("components/far.py", &source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let exclusion = find_exclusion(&discovery, Method::Get, "/api/far");
    assert_eq!(exclusion.reason, REASON_OPERATION_SPAN_CAP);
}

#[test]
fn handler_span_cap_excludes_long_signature() {
    let mut source = String::from(
        "from homeassistant.components.http import HomeAssistantView\n\n\nclass LongSigView(HomeAssistantView):\n    url = \"/api/long-sig\"\n\n    async def get(\n        self,\n",
    );
    for n in 0..20 {
        source.push_str(&format!("        param{n},\n"));
    }
    source.push_str("    ):\n        return None\n");
    let (_dir, repo) = write_repo(&[("components/long_sig.py", &source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let exclusion = find_exclusion(&discovery, Method::Get, "/api/long-sig");
    assert_eq!(exclusion.reason, REASON_HANDLER_SPAN_CAP);
}

#[test]
fn dynamic_missing_url_and_missing_methods_are_excluded() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class DynamicUrlView(HomeAssistantView):
    url = f"/api/dynamic/{entity_id}"

    async def get(self, request):
        return None


class NoUrlView(HomeAssistantView):
    async def get(self, request):
        return None


class NoMethodsView(HomeAssistantView):
    url = "/api/no-methods"
"#;
    let (_dir, repo) = write_repo(&[("components/edge.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);

    let dynamic = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(dynamic.reason, REASON_DYNAMIC_URL);
    let missing_url = find_exclusion(&discovery, Method::Get, UNKNOWN_PATH);
    assert_eq!(missing_url.reason, REASON_MISSING_URL);
    let missing_methods = find_exclusion(&discovery, Method::Get, "/api/no-methods");
    assert_eq!(missing_methods.reason, REASON_MISSING_METHODS);
}

#[test]
fn dedupes_canonical_routes() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class FirstView(HomeAssistantView):
    url = "/api/runs/{id}"
    extra_urls = ["/api/runs/{run_id}"]

    async def get(self, request):
        return None


class SecondView(HomeAssistantView):
    url = "/api/runs/:id"

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/dupes.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
    assert_eq!(discovery.routes[0].path, "/api/runs/{id}");
}

#[test]
fn route_order_is_deterministic() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class SecondView(HomeAssistantView):
    url = "/api/z"
    extra_urls = ["/api/y"]

    async def post(self, request):
        return None

    async def get(self, request):
        return None


class FirstView(HomeAssistantView):
    url = "/api/a"

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/order.py", source)]);
    let discovery = discover(&repo, &[]);
    let pairs: Vec<(Method, &str)> = discovery
        .routes
        .iter()
        .map(|route| (route.method, route.path.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            (Method::Get, "/api/z"),
            (Method::Get, "/api/y"),
            (Method::Post, "/api/z"),
            (Method::Post, "/api/y"),
            (Method::Get, "/api/a"),
        ]
    );

    // Re-running yields the identical order.
    let again = discover(&repo, &[]);
    assert_eq!(again.routes, discovery.routes);
}

#[test]
fn indirect_same_file_subclass_is_detected_as_view() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class BaseComponentView(HomeAssistantView):
    pass


class ConcreteView(BaseComponentView):
    url = "/api/concrete"

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/chain.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1);
    assert_eq!(discovery.routes[0].path, "/api/concrete");
}

#[test]
fn masking_skips_docstrings_and_comments() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class RealView(HomeAssistantView):
    """Fake docstring.

    class FakeView(HomeAssistantView):
        url = "/api/fake"
        async def get(self, request):
            return None
    """

    # class CommentedView(HomeAssistantView):
    #     url = "/api/commented"
    url = "/api/real"

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/masked.py", source)]);
    let discovery = discover(&repo, &[]);
    let paths: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/real"]);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn tab_indented_class_body_is_scanned() {
    let source = "from homeassistant.components.http import HomeAssistantView\n\n\nclass TabView(HomeAssistantView):\n\turl = \"/api/tabs\"\n\n\tasync def get(self, request):\n\t\treturn None\n";
    let (_dir, repo) = write_repo(&[("components/tabs.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
    assert_eq!(discovery.routes[0].path, "/api/tabs");
    assert_all_citations(&repo, &discovery);
}

#[test]
fn crlf_sources_produce_matching_citations() {
    let source = "from homeassistant.components.http import HomeAssistantView\r\n\r\n\r\nclass CrlfView(HomeAssistantView):\r\n    url = \"/api/crlf\"\r\n\r\n    async def get(self, request):\r\n        return None\r\n";
    let (_dir, repo) = write_repo(&[("components/crlf.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn raw_string_urls_are_static() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class RawView(HomeAssistantView):
    url = r"/api/raw/{id}"
    extra_urls = [r"/api/raw-extra"]

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/raw.py", source)]);
    let discovery = discover(&repo, &[]);
    let pairs: Vec<(Method, &str)> = discovery
        .routes
        .iter()
        .map(|route| (route.method, route.path.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            (Method::Get, "/api/raw/{id}"),
            (Method::Get, "/api/raw-extra"),
        ]
    );
    assert_all_citations(&repo, &discovery);
}

#[test]
fn all_http_methods_are_discovered() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class MethodsView(HomeAssistantView):
    url = "/api/methods"

    async def get(self, request): return None
    async def post(self, request): return None
    async def put(self, request): return None
    async def patch(self, request): return None
    async def delete(self, request): return None
    async def head(self, request): return None
    async def options(self, request): return None
"#;
    let (_dir, repo) = write_repo(&[("components/methods.py", source)]);
    let discovery = discover(&repo, &[]);
    let methods: Vec<Method> = discovery.routes.iter().map(|route| route.method).collect();
    assert_eq!(
        methods,
        [
            Method::Get,
            Method::Post,
            Method::Put,
            Method::Patch,
            Method::Delete,
            Method::Head,
            Method::Options,
        ]
    );
    assert_all_citations(&repo, &discovery);
}

#[test]
fn multi_method_view_emits_every_method_beyond_span_cap() {
    let mut source = String::from(
        "from homeassistant.components.http import HomeAssistantView\n\n\nclass StatesView(HomeAssistantView):\n    url = \"/api/states/{entity_id}\"\n\n    def get(self, request, entity_id):\n        return None\n\n",
    );
    for n in 0..20 {
        source.push_str(&format!("    # filler {n}\n"));
    }
    source.push_str("    async def post(self, request, entity_id):\n        return None\n\n");
    for n in 0..20 {
        source.push_str(&format!("    # filler {n}\n"));
    }
    source.push_str("    def delete(self, request, entity_id):\n        return None\n");
    let (_dir, repo) = write_repo(&[("components/states.py", &source)]);
    let discovery = discover(&repo, &[]);
    let methods: Vec<Method> = discovery
        .routes
        .iter()
        .filter(|route| route.path == "/api/states/{entity_id}")
        .map(|route| route.method)
        .collect();
    assert_eq!(methods, [Method::Get, Method::Post, Method::Delete]);
    assert!(
        discovery
            .exclusions
            .iter()
            .all(|exclusion| exclusion.path != "/api/states/{entity_id}")
    );
    assert_all_citations(&repo, &discovery);
}

#[test]
fn constant_url_views_fold_to_concrete_routes() {
    let source = r#"from homeassistant.components.http import HomeAssistantView
from homeassistant.const import URL_API_COMPONENTS

URL_API = "/api/"
URL_API_STATES = URL_API + "states"
URL_API_TEMPLATE = f"{URL_API}template"


class StatesView(HomeAssistantView):
    url = URL_API_STATES

    async def get(self, request):
        return None


class ComponentsView(HomeAssistantView):
    url = URL_API_COMPONENTS

    async def get(self, request):
        return None


class TemplateView(HomeAssistantView):
    url = URL_API_TEMPLATE

    async def post(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/api.py", source)]);
    let discovery = discover(&repo, &[]);
    find_route(&discovery, Method::Get, "/api/states");
    find_route(&discovery, Method::Get, "/api/components");
    find_route(&discovery, Method::Post, "/api/template");
    assert!(
        discovery
            .exclusions
            .iter()
            .all(|exclusion| exclusion.reason != REASON_DYNAMIC_URL),
        "constant URLs must not collapse into dynamic_url: {:?}",
        discovery.exclusions
    );
    assert_all_citations(&repo, &discovery);
}
