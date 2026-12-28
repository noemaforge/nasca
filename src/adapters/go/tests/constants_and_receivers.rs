use super::super::*;
use super::*;

#[test]
fn folds_package_constants_in_path_expressions() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

const (
    startPath = "/start"
    apiBase   = "/api"
)

type Server struct {
    mux *http.ServeMux
}

func (s *Server) routes() {
    s.mux.HandleFunc("GET "+startPath, handler)
    s.mux.Handle("POST "+apiBase+"/items", handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /start", "POST /api/items"]);
}

#[test]
fn struct_field_router_receiver_is_discovered() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

type Server struct {
    log any
    mux *http.ServeMux
}

func (s *Server) routes() {
    s.mux.HandleFunc("GET /healthz", handler)
    s.mux.Handle("POST /users", handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /healthz", "POST /users"]);
    assert_all_citations(&repo, &discovery);
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn struct_field_type_resolves_through_embedded_structs() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

type routerHolder struct {
    mux *http.ServeMux
}

type Server struct {
    routerHolder
}

func (s *Server) routes() {
    s.mux.HandleFunc("GET /embedded", handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /embedded"]);
}

#[test]
fn struct_field_chi_router_receiver_is_discovered() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "github.com/go-chi/chi/v5"

type API struct {
    r chi.Router
}

func (a *API) routes() {
    a.r.Get("/items", handler)
    a.r.Route("/admin", func(r chi.Router) {
        r.Post("/users", handler)
    })
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /items", "POST /admin/users"]);
}

#[test]
fn unresolvable_struct_field_receiver_is_excluded_not_dropped() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

type Server struct {
    db int
}

func (s *Server) routes() {
    s.mux.HandleFunc("GET /lost", handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert!(discovery.routes.is_empty(), "{:?}", route_paths(&discovery));
    let exclusion = find_exclusion(&discovery, Method::Get, "/lost");
    assert_eq!(exclusion.reason, REASON_ROUTER_UNRESOLVED);
}

#[test]
fn non_router_struct_fields_are_not_registrations() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

type cache struct{}

func (c *cache) Get(key string) string { return key }

type Server struct {
    cache *cache
    req   *http.Request
}

func (s *Server) routes() {
    _ = s.cache.Get("/not-a-route")
    _ = s.req.URL.Query().Get("q")
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert!(discovery.routes.is_empty(), "{:?}", route_paths(&discovery));
    assert!(
        !discovery
            .exclusions
            .iter()
            .any(|exclusion| exclusion.path == "/not-a-route"),
        "{:?}",
        discovery.exclusions
    );
}

#[test]
fn folds_string_constant_expressions_for_registrations() {
    let (_dir, repo) = write_repo(&[
        ("go.mod", "module example.com/app\n"),
        (
            "paths/paths.go",
            "package paths\n\nconst Base = \"/api\"\n\nconst Code = Base + \"/code\"\n",
        ),
        (
            "main.go",
            r#"package main

import (
    "net/http"

    "example.com/app/paths"
)

const (
    startPath  = "/start"
    verifyPath = startPath + "/verify"
)

func routes() {
    mux := http.NewServeMux()
    mux.HandleFunc("GET "+startPath, handler)
    mux.HandleFunc("POST "+verifyPath, handler)
    mux.Handle("POST "+paths.Code, handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
        ),
    ]);
    let discovery = discover(&repo);
    assert_eq!(
        route_paths(&discovery),
        ["GET /start", "POST /start/verify", "POST /api/code",]
    );
    assert_all_citations(&repo, &discovery);
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn folds_constants_that_carry_the_method_and_path() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

const (
    RouteDeleteAccount = "POST /api/account/deletion"
    RouteJob           = "GET /api/jobs/{id}"
)

type Server struct {
    mux *http.ServeMux
}

func (s *Server) routes() {
    s.mux.Handle(RouteDeleteAccount, handler)
    s.mux.Handle(RouteJob, handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(
        route_paths(&discovery),
        ["POST /api/account/deletion", "GET /api/jobs/{id}"]
    );
    assert_operation_citations_pass_gate(&repo, &discovery);
}

#[test]
fn unresolvable_constant_concatenation_is_a_dynamic_url_exclusion() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

func buildPath() string { return "/built" }

func routes() {
    mux := http.NewServeMux()
    mux.HandleFunc("GET "+buildPath(), handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert!(discovery.routes.is_empty(), "{:?}", route_paths(&discovery));
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
}

#[test]
fn constant_cycles_and_depth_limits_fail_closed() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

const (
    a = b + "/a"
    b = a + "/b"
)

func routes() {
    mux := http.NewServeMux()
    mux.HandleFunc(a, handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert!(discovery.routes.is_empty(), "{:?}", route_paths(&discovery));
    find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);

    let mut source = String::from("package main\n\nimport \"net/http\"\n\nconst c0 = \"/c0\"\n");
    for index in 1..=10 {
        source.push_str(&format!(
            "const c{index} = c{} + \"/c{index}\"\n",
            index - 1
        ));
    }
    source.push_str(
        "\nfunc routes() {\n    mux := http.NewServeMux()\n    mux.HandleFunc(c5, handler)\n    mux.HandleFunc(c10, handler)\n}\n\nfunc handler(w http.ResponseWriter, r *http.Request) {}\n",
    );
    let (_dir, repo) = write_repo(&[("main.go", &source)]);
    let discovery = discover(&repo);
    // c5 is within the depth bound; c10 exceeds it and fails closed.
    assert_eq!(route_paths(&discovery), ["GET /c0/c1/c2/c3/c4/c5"]);
    find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
}

#[test]
fn cross_package_and_cyclic_receiver_types_fail_closed() {
    let (_dir, repo) = write_repo(&[
        ("go.mod", "module example.com/app\n"),
        (
            "server/server.go",
            "package server\n\nimport \"net/http\"\n\ntype Server struct {\n    Mux *http.ServeMux\n}\n",
        ),
        (
            "main.go",
            r#"package main

import (
    "net/http"

    "example.com/app/server"
)

type X = Y
type Y = X

func routes(s *server.Server) {
    s.Mux.HandleFunc("GET /lost", handler)
    s.Mux.Get("/quiet", handler)
}

func cyclic(s *X) {
    s.Mux.HandleFunc("GET /cycle", handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
        ),
    ]);
    let discovery = discover(&repo);
    assert!(discovery.routes.is_empty(), "{:?}", route_paths(&discovery));
    assert_eq!(
        find_exclusion(&discovery, Method::Get, "/lost").reason,
        REASON_ROUTER_UNRESOLVED
    );
    assert_eq!(
        find_exclusion(&discovery, Method::Get, "/cycle").reason,
        REASON_ROUTER_UNRESOLVED
    );
    // `Get` on an uninspectable type stays quiet, like r.URL.Query().Get.
    assert!(
        !discovery
            .exclusions
            .iter()
            .any(|exclusion| exclusion.path == "/quiet"),
        "{:?}",
        discovery.exclusions
    );
}

#[test]
fn multi_name_declarations_shadow_package_constants() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

const p = "/pkg"

func build() (string, error) { return "/built", nil }

func shortDecl() {
    mux := http.NewServeMux()
    p, err := build()
    _ = err
    mux.HandleFunc(p, handler)
}

func varDecl() {
    mux := http.NewServeMux()
    var p string
    mux.HandleFunc(p, handler)
}

func rangeDecl(values []string) {
    mux := http.NewServeMux()
    for p, v := range values {
        _ = v
        mux.HandleFunc(p, handler)
    }
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert!(
        !discovery.routes.iter().any(|route| route.path == "/pkg"),
        "the local p must shadow the package constant: {:?}",
        route_paths(&discovery)
    );
    find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
}

#[test]
fn duplicate_constant_declarations_fail_closed() {
    let (_dir, repo) = write_repo(&[
        ("a.go", "package main\n\nconst dup = \"/one\"\n"),
        ("b.go", "package main\n\nconst dup = \"/two\"\n"),
        (
            "main.go",
            "package main\n\nimport \"net/http\"\n\nfunc routes() {\n    mux := http.NewServeMux()\n    mux.HandleFunc(\"GET \"+dup, handler)\n}\n\nfunc handler(w http.ResponseWriter, r *http.Request) {}\n",
        ),
    ]);
    let discovery = discover(&repo);
    assert!(discovery.routes.is_empty(), "{:?}", route_paths(&discovery));
    find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
}

#[test]
fn reassigned_path_bindings_fail_closed() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

func branch(cond bool) {
    mux := http.NewServeMux()
    p := "/a"
    if cond {
        p = "/b"
    }
    mux.HandleFunc(p, handler)
}

func compound() {
    mux := http.NewServeMux()
    p := "/api"
    p += "/v1"
    mux.HandleFunc(p, handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert!(
        discovery.routes.is_empty(),
        "a reassigned path must not keep its old value: {:?}",
        route_paths(&discovery)
    );
    find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
}

#[test]
fn imported_custom_router_field_fails_closed() {
    let (_dir, repo) = write_repo(&[
        ("go.mod", "module example.com/app\n"),
        (
            "custom/custom.go",
            "package custom\n\nimport \"net/http\"\n\ntype Router interface {\n    HandleFunc(string, http.HandlerFunc)\n    Get(string, http.HandlerFunc)\n}\n",
        ),
        (
            "main.go",
            r#"package main

import (
    "net/http"

    "example.com/app/custom"
)

type Server struct {
    r custom.Router
}

func (s *Server) routes() {
    s.r.HandleFunc("GET /x", handler)
    s.r.Get("/quiet", handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
        ),
    ]);
    let discovery = discover(&repo);
    assert!(discovery.routes.is_empty(), "{:?}", route_paths(&discovery));
    assert_eq!(
        find_exclusion(&discovery, Method::Get, "/x").reason,
        REASON_ROUTER_UNRESOLVED
    );
    // `Get` on an uninspectable type stays quiet.
    assert!(
        !discovery
            .exclusions
            .iter()
            .any(|exclusion| exclusion.path == "/quiet"),
        "{:?}",
        discovery.exclusions
    );
}

#[test]
fn call_site_scan_skips_method_declarations() {
    let source = r#"package main

import "net/http"

func attach(mux *http.ServeMux, h http.Handler) {
	mux.Handle("GET /x", h)
}

type T struct{}

func (t *T) attach(mux *http.ServeMux, h http.Handler) {
	mux.Handle("GET /y", h)
}

func wire(mux *http.ServeMux) {
	attach(mux, http.HandlerFunc(real))
}

func real(w http.ResponseWriter, r *http.Request) {}
"#;
    let parsed = [parse_go_file("main.go".to_owned(), source.to_owned(), 0)];
    let calls: Vec<Vec<GoCall>> = parsed
        .iter()
        .map(|file| scan_calls(file.masked()))
        .collect();
    let index = func_index(&parsed);
    let resolver = HandlerResolver {
        files: &parsed,
        module_path: None,
        index: &index,
        calls: &calls,
        visiting: HashSet::new(),
        steps: 0,
        param_subst: Vec::new(),
        wrapper_closures: Vec::new(),
    };
    let attach = parsed[0]
        .funcs
        .iter()
        .find(|func| func.name.as_deref() == Some("attach") && func.receiver.is_none())
        .expect("attach func");
    let sites = resolver.find_call_sites(attach);
    assert_eq!(
        sites.len(),
        1,
        "method declaration counted as call site: {sites:?}"
    );
}
