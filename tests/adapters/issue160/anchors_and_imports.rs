//! Regression tests for issue #160 (python-ha adapter), found by full-source
//! ingest of home-assistant/core @ 09fa2d5:
//!
//! 1. `CalendarEvent` was parked as unreachable because handler annotations
//!    were framework types (`web.Request`/`web.Response`) and payload types
//!    returned through list/Optional wrappers or typed helper calls were not
//!    followed.
//! 2. `probatio.Schema` helpers were not discovered (only `vol.Schema` was).
//! 3. `/api/states/{entity_id}` emitted GET only; POST/DELETE were excluded by
//!    the span cap even though the source registers all three methods.
//! 4. Constant-URL views (`url = URL_API*`) collapsed into a single
//!    `dynamic_url` exclusion instead of resolving to concrete paths.

use std::path::Path;

use nasca::adapters::{AdapterDiscovery, FrameworkAdapter, GlobPattern, PythonHaAdapter};
use nasca::core::discovery::Method;

use super::helpers::*;
use super::views_and_constants::operation_gate_status;

// ---------------------------------------------------------------------------
// Remediation round 2: strict class anchor, source-ordered resolution,
// repo-aware adapter resolver, framework alias filtering
// ---------------------------------------------------------------------------

fn discover_scoped_components(repo: &Path) -> AdapterDiscovery {
    PythonHaAdapter
        .discover(repo, &[GlobPattern::new("homeassistant/components/**")])
        .expect("discover scoped python-ha fixture")
}

fn assert_gate_rejects(repo: &Path, file: &str, start: u32, end: u32, path: &str, why: &str) {
    let (workspace, portable) = operation_gate_status(repo, file, start, end, "GET", path);
    assert!(!workspace, "workspace gate must reject GET {path} ({why})");
    assert!(!portable, "portable gate must reject GET {path} ({why})");
}

fn assert_gate_accepts(repo: &Path, file: &str, start: u32, end: u32, path: &str, why: &str) {
    let (workspace, portable) = operation_gate_status(repo, file, start, end, "GET", path);
    assert!(workspace, "workspace gate must accept GET {path} ({why})");
    assert!(portable, "portable gate must accept GET {path} ({why})");
}

#[test]
fn class_block_anchor_rejects_literal_fragments_of_dynamic_url_expressions() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "url = \"/api/real\" + \"/fake\"",
            "concat literal",
            &["/api/real"],
        ),
        (
            "url = \"/api/real\" + suffix",
            "concat dynamic",
            &["/api/real"],
        ),
        (
            "url = \"/api/real\" if cond else \"/api/other\"",
            "ternary",
            &["/api/real", "/api/other"],
        ),
        (
            "url = \"/api/main\"\n    extra_urls = [\"/api/\" + \"/b\"]",
            "extra_urls concat",
            &["/api/", "/api/b"],
        ),
        (
            "url = \"/api/main\"\n    extra_urls = [f\"/api/{x}\"]",
            "extra_urls fstring",
            &["/api/{x}"],
        ),
    ];
    for (decl, label, rejected) in cases {
        let source = format!(
            "from homeassistant.components.http import HomeAssistantView\n\n\nclass V(HomeAssistantView):\n    {decl}\n\n    async def get(self, request):\n        return None\n"
        );
        let (_dir, repo) = write_repo(&[("components/v.py", &source)]);
        let end = source.lines().count() as u32;
        for path in *rejected {
            assert_gate_rejects(&repo, "components/v.py", 4, end, path, label);
        }
    }

    // The fully folded literal concatenation itself still anchors.
    let source = "from homeassistant.components.http import HomeAssistantView\n\n\nclass V(HomeAssistantView):\n    url = \"/api/real\" + \"/fake\"\n\n    async def get(self, request):\n        return None\n";
    let (_dir, repo) = write_repo(&[("components/v.py", source)]);
    let end = source.lines().count() as u32;
    assert_gate_accepts(
        &repo,
        "components/v.py",
        4,
        end,
        "/api/real/fake",
        "folded concat",
    );

    // The non-class fallback block applies the same static-only rule: a
    // literal fragment of a dynamic expression never anchors without a class
    // header either.
    let fallback_concat = "    url = \"/api/real\" + suffix\n\n    async def get(self, request):\n        return None\n";
    let (_dir, repo) = write_repo(&[("components/v.py", fallback_concat)]);
    assert_gate_rejects(
        &repo,
        "components/v.py",
        1,
        4,
        "/api/real",
        "fallback concat prefix",
    );
    let fallback_extra = "    url = \"/api/main\"\n    extra_urls = [\"/api/\" + \"/b\"]\n\n    async def get(self, request):\n        return None\n";
    let (_dir, repo) = write_repo(&[("components/v.py", fallback_extra)]);
    assert_gate_rejects(
        &repo,
        "components/v.py",
        1,
        5,
        "/api/b",
        "fallback extra_urls concat fragment",
    );
    assert_gate_rejects(
        &repo,
        "components/v.py",
        1,
        5,
        "/api/",
        "fallback extra_urls concat prefix",
    );
}

#[test]
fn adjacent_string_url_is_static_and_anchors_in_both_gates() {
    let source = "from homeassistant.components.http import HomeAssistantView\n\n\nclass V(HomeAssistantView):\n    url = \"/api/\" \"multi\"\n\n    async def get(self, request):\n        return None\n";
    let (_dir, repo) = write_repo(&[("components/v.py", source)]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/multi");
    assert!(
        discovery.routes.iter().all(|route| route.path != "/api/"),
        "adjacent string literals must fold to the full URL: {:?}",
        discovery.routes
    );
    assert_operation_citations_pass_gate(&repo, &discovery);
    let end = source.lines().count() as u32;
    assert_gate_accepts(
        &repo,
        "components/v.py",
        4,
        end,
        "/api/multi",
        "adjacent literal",
    );
    assert_gate_rejects(
        &repo,
        "components/v.py",
        4,
        end,
        "/api/",
        "adjacent literal prefix",
    );
}

#[test]
fn top_level_import_after_assignment_wins_and_gate_agrees() {
    let (_dir, repo) = write_repo(&[
        ("pkg/__init__.py", ""),
        ("pkg/consts.py", "API_PATH = \"/api/from-import\"\n"),
        (
            "pkg/views.py",
            "from homeassistant.components.http import HomeAssistantView\nAPI_PATH = \"/api/local\"\nfrom .consts import API_PATH\n\n\nclass V(HomeAssistantView):\n    url = API_PATH\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/from-import");
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/api/local"),
        "import after assignment must win: {:?}",
        discovery.routes
    );
    assert_operation_citations_pass_gate(&repo, &discovery);
    assert_gate_accepts(
        &repo,
        "pkg/views.py",
        6,
        10,
        "/api/from-import",
        "import after assignment",
    );
    assert_gate_rejects(
        &repo,
        "pkg/views.py",
        6,
        10,
        "/api/local",
        "stale assignment before import",
    );

    // Import before assignment still resolves to the later assignment.
    let (_dir, repo) = write_repo(&[
        ("pkg/__init__.py", ""),
        ("pkg/consts.py", "API_PATH = \"/api/from-import\"\n"),
        (
            "pkg/views.py",
            "from homeassistant.components.http import HomeAssistantView\nfrom .consts import API_PATH\nAPI_PATH = \"/api/local\"\n\n\nclass V(HomeAssistantView):\n    url = API_PATH\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/local");
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/api/from-import"),
        "assignment after import must win: {:?}",
        discovery.routes
    );
    assert_operation_citations_pass_gate(&repo, &discovery);
    assert_gate_accepts(
        &repo,
        "pkg/views.py",
        6,
        10,
        "/api/local",
        "assignment after import",
    );
    assert_gate_rejects(
        &repo,
        "pkg/views.py",
        6,
        10,
        "/api/from-import",
        "overridden import",
    );
}

#[test]
fn scoped_include_resolves_repo_local_const_py_for_adapter_and_gate() {
    let (_dir, repo) = write_repo(&[
        (
            "homeassistant/const.py",
            "URL_API_STATES = \"/api/custom-states\"\n",
        ),
        (
            "homeassistant/components/http/__init__.py",
            "class HomeAssistantView:\n    url: str | None = None\n",
        ),
        (
            "homeassistant/components/api/views.py",
            "from homeassistant.components.http import HomeAssistantView\nfrom homeassistant.const import URL_API_STATES\n\n\nclass StatesView(HomeAssistantView):\n    url = URL_API_STATES\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover_scoped_components(&repo);
    find_route(&discovery, Method::Get, "/api/custom-states");
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/api/states"),
        "repo-local const.py must override the built-in table out of include scope: {:?}",
        discovery.routes
    );
    assert_operation_citations_pass_gate(&repo, &discovery);

    // Non-foldable repo-local constant: adapter excludes dynamic_url and the
    // gate does not fall back to the built-in value.
    let (_dir, repo) = write_repo(&[
        ("homeassistant/const.py", "URL_API = 42\n"),
        (
            "homeassistant/components/http/__init__.py",
            "class HomeAssistantView:\n    url: str | None = None\n",
        ),
        (
            "homeassistant/components/api/views.py",
            "from homeassistant.components.http import HomeAssistantView\nfrom homeassistant.const import URL_API\n\n\nclass ApiView(HomeAssistantView):\n    url = URL_API\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover_scoped_components(&repo);
    assert!(
        discovery.routes.is_empty(),
        "non-string repo-local constant must not fold: {:?}",
        discovery.routes
    );
    assert!(
        discovery
            .exclusions
            .iter()
            .any(|exclusion| exclusion.reason == "dynamic_url"),
        "non-string repo-local constant must fail closed: {:?}",
        discovery.exclusions
    );
    assert_gate_rejects(
        &repo,
        "homeassistant/components/api/views.py",
        5,
        9,
        "/api/",
        "non-string repo-local constant",
    );
}

#[test]
fn scoped_include_resolves_module_import_alias_of_repo_const_py() {
    let (_dir, repo) = write_repo(&[
        (
            "homeassistant/const.py",
            "URL_API_STATES = \"/api/custom-states\"\n",
        ),
        (
            "homeassistant/components/http/__init__.py",
            "class HomeAssistantView:\n    url: str | None = None\n",
        ),
        (
            "homeassistant/components/api/views.py",
            "from homeassistant.components.http import HomeAssistantView\nimport homeassistant.const as hc\n\n\nclass StatesView(HomeAssistantView):\n    url = hc.URL_API_STATES\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover_scoped_components(&repo);
    find_route(&discovery, Method::Get, "/api/custom-states");
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn unaliased_dotted_module_import_resolves_constant() {
    let (_dir, repo) = write_repo(&[
        ("pkg/__init__.py", ""),
        ("pkg/consts.py", "API_PATH = \"/api/things\"\n"),
        (
            "pkg/views.py",
            "from homeassistant.components.http import HomeAssistantView\nimport pkg.consts\n\n\nclass V(HomeAssistantView):\n    url = pkg.consts.API_PATH\n\n    async def get(self, request):\n        return None\n",
        ),
    ]);
    let discovery = discover(&repo);
    find_route(&discovery, Method::Get, "/api/things");
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn framework_import_aliases_and_mixed_annotations_filter_per_reference() {
    let source = r#"from typing import TypedDict
import aiohttp.web as web
from aiohttp.web import Request as Req
from aiohttp.web import Response as WebResp
from homeassistant.components.http import HomeAssistantView


class Payload(TypedDict):
    x: str


class Request(TypedDict):
    q: str


class Aliased(HomeAssistantView):
    url = "/api/aliased"

    async def get(self, request: Req) -> WebResp:
        return None


class PayloadView(HomeAssistantView):
    url = "/api/payload"

    async def get(self, request: Req) -> list[Payload]:
        return None


class Mixed(HomeAssistantView):
    url = "/api/mixed"

    async def get(self, request: web.Request) -> tuple[Request, web.Request]:
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/v.py", source)]);
    let discovery = discover(&repo);
    let aliased = find_route(&discovery, Method::Get, "/api/aliased");
    assert!(
        aliased.schema_seeds.is_empty(),
        "aliased framework Request/Response must not seed schemas: {:?}",
        aliased.schema_seeds
    );
    assert!(!aliased.schema_seed_unknown);
    let payload = find_route(&discovery, Method::Get, "/api/payload");
    assert_eq!(payload.schema_seeds, ["Payload".to_owned()]);
    let mixed = find_route(&discovery, Method::Get, "/api/mixed");
    assert_eq!(
        mixed.schema_seeds,
        ["Request".to_owned()],
        "bare user Request must survive a qualified web.Request in the same annotation"
    );
    let mut names: Vec<&str> = discovery
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Payload", "Request"]);
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn multi_method_extra_urls_far_handler_emits_and_anchors() {
    let mut source = String::from(
        "from homeassistant.components.http import HomeAssistantView\n\n\nclass V(HomeAssistantView):\n    url = \"/api/a\"\n    extra_urls = [\"/api/b\"]\n\n    def get(self, request):\n        return None\n",
    );
    for n in 0..20 {
        source.push_str(&format!("    # filler {n}\n"));
    }
    source.push_str("    def post(self, request):\n        return None\n");
    let (_dir, repo) = write_repo(&[("components/v.py", &source)]);
    let discovery = discover(&repo);
    for (method, path) in [
        (Method::Get, "/api/a"),
        (Method::Get, "/api/b"),
        (Method::Post, "/api/a"),
        (Method::Post, "/api/b"),
    ] {
        find_route(&discovery, method, path);
    }
    assert!(
        discovery
            .exclusions
            .iter()
            .all(|exclusion| exclusion.path != "/api/b"),
        "far extra_urls handler must not be excluded: {:?}",
        discovery.exclusions
    );
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn same_named_dynamic_views_in_different_files_keep_distinct_exclusions() {
    let source_a = "from homeassistant.components.http import HomeAssistantView\n\n\nclass Dyn(HomeAssistantView):\n    url = f\"/api/a/{x}\"\n\n    async def get(self, request, x):\n        return None\n";
    let source_b = "from homeassistant.components.http import HomeAssistantView\n\n\nclass Dyn(HomeAssistantView):\n    url = f\"/api/b/{y}\"\n\n    async def get(self, request, y):\n        return None\n";
    let (_dir, repo) = write_repo(&[("components/a.py", source_a), ("components/b.py", source_b)]);
    let discovery = discover(&repo);
    let dynamic: Vec<&str> = discovery
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.reason == "dynamic_url")
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(
        dynamic.len(),
        2,
        "same-named dynamic views in different files must not collapse: {dynamic:?}"
    );
    assert_ne!(dynamic[0], dynamic[1]);
}
