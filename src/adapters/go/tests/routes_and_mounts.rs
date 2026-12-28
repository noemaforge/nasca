use super::super::*;
use super::*;

#[test]
fn detects_go_module_and_http_sources() {
    let (_dir, chi_mod) = write_repo(&[(
        "go.mod",
        "module example.com/app\n\nrequire github.com/go-chi/chi/v5 v5.0.0\n",
    )]);
    assert!(GoAdapter.detect(&chi_mod));

    let (_dir, http_source) = write_repo(&[(
        "main.go",
        "package main\n\nimport \"net/http\"\n\nfunc main() { http.ListenAndServe(\":8080\", nil) }\n",
    )]);
    assert!(GoAdapter.detect(&http_source));

    let (_dir, plain) = write_repo(&[(
        "main.go",
        "package main\n\nfunc main() { println(\"hello\") }\n",
    )]);
    assert!(!GoAdapter.detect(&plain));

    let (_dir, quoted) = write_repo(&[(
        "main.go",
        "package main\n\n// import \"net/http\" is only a comment\nfunc main() {}\n",
    )]);
    assert!(!GoAdapter.detect(&quoted));
}

#[test]
fn discovers_nethttp_patterns_legacy_and_reports_unsupported_forms() {
    let (_dir, repo) = write_repo(&[("main.go", NETHTTP_APP)]);
    let discovery = discover(&repo);
    assert_eq!(
        route_paths(&discovery),
        ["GET /users/{id}", "POST /users", "GET /legacy",]
    );
    find_exclusion(&discovery, Method::Get, "/files/{path...}");
    assert_eq!(
        find_exclusion(&discovery, Method::Get, "/files/{path...}").reason,
        REASON_UNSUPPORTED_PATH_TEMPLATE
    );
    let host = discovery
        .exclusions
        .iter()
        .find(|exclusion| exclusion.reason == REASON_UNSUPPORTED_PATH)
        .expect("host pattern exclusion");
    assert_eq!(host.path, UNSUPPORTED_PATH);
    assert_all_citations(&repo, &discovery);
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn discovers_chi_routes_route_group_with_and_method() {
    let (_dir, repo) = write_repo(&[("main.go", CHI_APP)]);
    let discovery = discover(&repo);
    assert_eq!(
        route_paths(&discovery),
        [
            "GET /runs",
            "POST /runs",
            "GET /items/{id}",
            "DELETE /items/{id}",
            "GET /page",
            "PUT /method",
            "GET /handle",
        ]
    );
    assert_all_citations(&repo, &discovery);
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn unnamed_chi_route_callback_param_fails_closed() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import (
    "net/http"
    "github.com/go-chi/chi/v5"
)

func routes() {
    r := chi.NewRouter()
    r.Route("/items", func(chi.Router) {
    })
    r.Get("/health", health)
}

func health(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /health"]);
    let exclusion = find_exclusion(
        &discovery,
        Method::Get,
        "/items/<mounted-router-unresolved>",
    );
    assert_eq!(exclusion.reason, REASON_MOUNTED_ROUTER_UNRESOLVED);
}

#[test]
fn mounts_compose_across_files_and_package_variables() {
    let (_dir, repo) = write_repo(&[
        ("go.mod", "module example.com/app\n"),
        (
            "main.go",
            r#"package main

import (
    "github.com/go-chi/chi/v5"
    "example.com/app/api"
)

func routes() {
    r := chi.NewRouter()
    r.Mount("/api", api.Router())
    r.Mount("/sub", sub)
    r.Get("/health", health)
}
"#,
        ),
        (
            "api/router.go",
            r#"package api

import "github.com/go-chi/chi/v5"

func Router() chi.Router {
    r := chi.NewRouter()
    r.Route("/items", func(r chi.Router) {
        r.Get("/{id}", getItem)
    })
    return r
}
"#,
        ),
        (
            "sub.go",
            r#"package main

import "github.com/go-chi/chi/v5"

var sub = chi.NewRouter()

func registerSub() {
    sub.Get("/ping", ping)
}
"#,
        ),
    ]);
    let discovery = discover(&repo);
    assert_eq!(
        route_paths(&discovery),
        ["GET /api/items/{id}", "GET /health", "GET /sub/ping"]
    );
    assert_all_citations(&repo, &discovery);
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn unresolved_mounts_fail_closed_instead_of_rooting_routes() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "github.com/go-chi/chi/v5"

func buildRouter(flag bool) chi.Router {
    if flag {
        a := chi.NewRouter()
        a.Get("/a", handlerA)
        return a
    }
    b := chi.NewRouter()
    b.Get("/b", handlerB)
    return b
}

func routes() {
    r := chi.NewRouter()
    r.Mount("/api", buildRouter(true))
}
"#,
    )]);
    let discovery = discover(&repo);
    assert!(discovery.routes.is_empty(), "{:?}", route_paths(&discovery));
    find_exclusion(&discovery, Method::Get, "/api/<mounted-router-unresolved>");
    find_exclusion(&discovery, Method::Get, "/a");
    find_exclusion(&discovery, Method::Get, "/b");
    for path in ["/a", "/b", "/api/a", "/api/b"] {
        assert!(
            !discovery.routes.iter().any(|route| route.path == path),
            "{path} must not be rooted"
        );
    }
}

#[test]
fn adjacent_router_declarations_and_selector_bases_do_not_leak_router_ness() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "chi"

type cache struct{}

func (c *cache) Get(key string) string { return key }

func routes() {
    c := &cache{}
    var rr chi.Router
    _ = rr
    _ = c.Get("/not-a-route")
    s := struct{ r chi.Router }{}
    _ = s.r.Get("/field", handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert!(
        route_paths(&discovery).is_empty(),
        "{:?}",
        route_paths(&discovery)
    );
}

#[test]
fn non_router_receivers_are_not_registrations() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

type cache struct{}

func (c *cache) Get(key string) string { return key }
func (c *cache) Handle(key string)    {}

func routes() {
    c := &cache{}
    _ = c.Get("/not-a-route")
    c.Handle("/also-not-a-route")
    mux := http.NewServeMux()
    mux.HandleFunc("GET /real", real)
    mux.HandleFunc("GET /query", func(w http.ResponseWriter, r *http.Request) {
        _ = r.URL.Query().Get("err")
        _ = r.Header.Get("Accept-Encoding")
    })
}

func real(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /real", "GET /query"]);
    assert!(
        discovery
            .exclusions
            .iter()
            .all(|exclusion| exclusion.reason != REASON_INVALID_URL),
        "{:?}",
        discovery.exclusions
    );
    assert!(
        discovery
            .exclusions
            .iter()
            .all(|exclusion| exclusion.path != "/not-a-route"
                && exclusion.path != "/also-not-a-route")
    );
}

#[test]
fn dynamic_mount_prefix_is_reported_and_never_used_as_a_route_prefix() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "github.com/go-chi/chi/v5"

func routes(dynamic string) {
    r := chi.NewRouter()
    sub := chi.NewRouter()
    sub.Get("/x", handler)
    r.Mount(dynamic, sub)
}
"#,
    )]);
    let discovery = discover(&repo);
    assert!(discovery.routes.is_empty(), "{:?}", route_paths(&discovery));
    find_exclusion(&discovery, Method::Get, "/<mounted-router-unresolved>");
    find_exclusion(&discovery, Method::Get, "/x");
}

#[test]
fn dynamic_route_prefix_does_not_root_the_closure_routes() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "github.com/go-chi/chi/v5"

func routes(dynamic string) {
    r := chi.NewRouter()
    r.Route(dynamic, func(r chi.Router) {
        r.Get("/x", handler)
    })
}
"#,
    )]);
    let discovery = discover(&repo);
    assert!(discovery.routes.is_empty(), "{:?}", route_paths(&discovery));
    find_exclusion(&discovery, Method::Get, "/<dynamic-url>");
    find_exclusion(&discovery, Method::Get, "/x");
}

#[test]
fn named_route_callback_keeps_its_prefix() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "github.com/go-chi/chi/v5"

func apiRoutes(r chi.Router) {
    r.Get("/x", handler)
}

func routes() {
    r := chi.NewRouter()
    r.Route("/api", apiRoutes)
}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /api/x"]);
}

#[test]
fn prefix_expansion_cap_is_reported() {
    let mut source = String::from(
        "package main\n\nimport \"github.com/go-chi/chi/v5\"\n\nfunc routes() {\n    r := chi.NewRouter()\n    sub := chi.NewRouter()\n    sub.Get(\"/x\", handler)\n",
    );
    for index in 0..17 {
        source.push_str(&format!("    r.Mount(\"/m{index}\", sub)\n"));
    }
    source.push_str("}\n");
    let (_dir, repo) = write_repo(&[("main.go", &source)]);
    let discovery = discover(&repo);
    assert_eq!(discovery.routes.len(), 16, "{:?}", route_paths(&discovery));
    let exclusion = discovery
        .exclusions
        .iter()
        .find(|exclusion| exclusion.reason == "mount_prefix_limit_exceeded")
        .expect("prefix-limit exclusion");
    assert_eq!(exclusion.path, "/m16");
}

#[test]
fn prefix_budget_exhaustion_is_reported() {
    let mut source = String::from(
        "package main\n\nimport \"github.com/go-chi/chi/v5\"\n\nfunc routes() {\n    r := chi.NewRouter()\n    sub := chi.NewRouter()\n    sub.Get(\"/x\", handler)\n",
    );
    for index in 0..20 {
        source.push_str(&format!("    r.Mount(\"/m{index}\", sub)\n"));
    }
    source.push_str("}\n");
    let (_dir, repo) = write_repo(&[("main.go", &source)]);
    TEST_PREFIX_BUDGET.with(|cell| cell.set(Some(4)));
    let discovery = discover(&repo);
    TEST_PREFIX_BUDGET.with(|cell| cell.set(None));
    assert!(
        discovery
            .exclusions
            .iter()
            .any(|exclusion| exclusion.reason == "mount_prefix_budget_exhausted"),
        "{:?}",
        discovery.exclusions
    );
}

#[test]
fn one_router_mounted_at_two_prefixes_yields_both_paths() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "github.com/go-chi/chi/v5"

func routes() {
    r := chi.NewRouter()
    sub := chi.NewRouter()
    sub.Get("/x", handler)
    r.Mount("/a", sub)
    r.Mount("/b", sub)
}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /a/x", "GET /b/x"]);
}

#[test]
fn mount_cycles_terminate_fail_closed() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "github.com/go-chi/chi/v5"

var a chi.Router
var b chi.Router

func init() {
    a = chi.NewRouter()
    b = chi.NewRouter()
    a.Mount("/a", b)
    b.Mount("/b", a)
    a.Get("/x", handler)
}
"#,
    )]);
    let discovery = discover(&repo);
    assert!(discovery.routes.is_empty(), "{:?}", route_paths(&discovery));
    find_exclusion(&discovery, Method::Get, "/x");
}

#[test]
fn struct_field_mount_target_composes_prefix() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "github.com/go-chi/chi/v5"

type Server struct {
    r chi.Router
}

func (s *Server) routes() {
    s.r.Get("/x", handler)
}

func mount(outer chi.Router, s *Server) {
    outer.Mount("/api", s.r)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /api/x"]);
    assert!(
        !discovery
            .exclusions
            .iter()
            .any(|exclusion| exclusion.reason == REASON_MOUNTED_ROUTER_UNRESOLVED),
        "{:?}",
        discovery.exclusions
    );
}

#[test]
fn http_default_serve_mux_registrations_are_routes() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

func routes() {
    http.DefaultServeMux.HandleFunc("/direct", direct)
    http.HandleFunc("/legacy", legacy)
}

func direct(w http.ResponseWriter, r *http.Request) {}
func legacy(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /direct", "GET /legacy"]);
}

#[test]
fn unsupported_method_tokens_are_reported() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "github.com/go-chi/chi/v5"

func routes() {
    r := chi.NewRouter()
    r.MethodFunc("LINK", "/link", handler)
    r.Method("WOOHOO", "/woo", handler)
    r.Method("GET", "/real", handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /real"]);
    assert_eq!(
        find_exclusion(&discovery, Method::Get, "/link").reason,
        REASON_UNSUPPORTED_METHOD
    );
    assert_eq!(
        find_exclusion(&discovery, Method::Get, "/woo").reason,
        REASON_UNSUPPORTED_METHOD
    );
}
