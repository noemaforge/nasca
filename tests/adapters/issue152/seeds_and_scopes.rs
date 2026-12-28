//! Regression tests for issue #152: Go handler spans must resolve to the
//! function actually passed to the router registration call, not to a
//! same-named function on another receiver.
//!
//! The fixture mirrors the three sagabreaker mis-attributions:
//!
//! - `POST /works/{work}/publish` passed `a.publish` (a method value on
//!   `*api`) and cited `DetailService.publish` from an earlier file.
//! - `POST /works/{work}/questions` passed a local `create` handler built by
//!   `protectPaid(..., http.HandlerFunc(h.create))` and cited `api.create`
//!   (same file as the registration).
//! - `POST .../atlas/detail` passed `create`, a parameter traced through
//!   `newAtlasAPI` return values, and cited `QuestionAPI.create`.

use nasca::app::{App, SchemaSelection};
use nasca::core::discovery::Method;
use nasca::io::store::TaskStatus;

use super::helpers::*;

const QUALIFIED_SEED_FILES: &[(&str, &str)] = &[
    ("go.mod", "module example.com/qual\n"),
    (
        "models/input.go",
        r#"package models

type Input struct {
	Name string `json:"name"`
}
"#,
    ),
    (
        "api/handlers.go",
        r#"package api

import (
	"encoding/json"
	"net/http"

	"example.com/qual/models"
)

func handleVar(w http.ResponseWriter, r *http.Request) {
	var in models.Input
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func handleParam(w http.ResponseWriter, r *http.Request, in models.Input) {
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func handleComposite(w http.ResponseWriter, r *http.Request) {
	in := &models.Input{}
	_ = json.NewDecoder(r.Body).Decode(in)
}

func handleNew(w http.ResponseWriter, r *http.Request) {
	in := new(models.Input)
	_ = json.NewDecoder(r.Body).Decode(in)
}

func handleDirect(w http.ResponseWriter, r *http.Request) {
	_ = json.NewDecoder(r.Body).Decode(&models.Input{})
}

func routes() {
	mux := http.NewServeMux()
	mux.HandleFunc("POST /var", handleVar)
	mux.HandleFunc("POST /param", handleParam)
	mux.HandleFunc("POST /composite", handleComposite)
	mux.HandleFunc("POST /new", handleNew)
	mux.HandleFunc("POST /direct", handleDirect)
}
"#,
    ),
];

#[test]
fn qualified_type_seeds_resolve_to_unqualified_schema_names() {
    let discovery = discover(QUALIFIED_SEED_FILES);
    assert!(
        discovery
            .schemas
            .iter()
            .any(|schema| schema.name == "Input"),
        "missing Input schema"
    );
    for (path, handler) in [
        ("/var", "handleVar"),
        ("/param", "handleParam"),
        ("/composite", "handleComposite"),
        ("/new", "handleNew"),
        ("/direct", "handleDirect"),
    ] {
        let route = find_route(&discovery, Method::Post, path);
        assert_eq!(route.schema_seeds, ["Input"], "{path}");
        assert!(!route.schema_seed_unknown, "{path}");
        assert!(
            route
                .handler_citation
                .snippet
                .contains(&format!("func {handler}(")),
            "{path}: wrong handler cited: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn qualified_type_seeds_keep_schema_in_reachable_mode() {
    let (_dir, repo) = write_repo(QUALIFIED_SEED_FILES);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover reachable");
    assert_eq!(summary.schema_selection, SchemaSelection::Reachable);
    assert_eq!(summary.schemas_discovered, 1);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 0);
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    let store = app.store().expect("store");
    let task = store
        .get_task("schema:Input")
        .expect("get schema")
        .expect("Input schema task");
    assert_eq!(task.status, TaskStatus::Pending);
}

#[test]
fn control_header_init_bindings_do_not_leak_scope() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func buildSecond() http.Handler { return http.HandlerFunc(second) }

func routesIf() {
	h := http.HandlerFunc(first)
	if h := buildSecond(); h != nil {
		_ = h
	}
	mux := http.NewServeMux()
	mux.Handle("GET /if", h)
}

func routesFor() {
	h := http.HandlerFunc(first)
	for h := buildSecond(); h != nil; {
		break
	}
	mux := http.NewServeMux()
	mux.Handle("GET /for", h)
}

func routesSwitch() {
	h := http.HandlerFunc(first)
	switch h := buildSecond(); h != nil {
	case true:
		_ = h
	}
	mux := http.NewServeMux()
	mux.Handle("GET /switch", h)
}

func routesIfAssign() {
	h := http.HandlerFunc(first)
	if cond := true; cond {
		h = http.HandlerFunc(second)
	}
	mux := http.NewServeMux()
	mux.Handle("GET /ifassign", h)
}
"#,
    )]);
    for path in ["/if", "/for", "/switch", "/ifassign"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: shadowed header binding leaked: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func second("),
            "{path}: wrong handler cited: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn selector_lhs_assignment_does_not_shadow_local_handler() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

type S struct{ handler http.Handler }

func routes() {
	handler := http.HandlerFunc(first)
	s := &S{}
	s.handler = http.HandlerFunc(second)
	mux := http.NewServeMux()
	mux.Handle("GET /x", handler)
}

func routesRead() {
	handler := http.HandlerFunc(first)
	s := &S{}
	_ = s.handler
	mux := http.NewServeMux()
	mux.Handle("GET /y", handler)
}
"#,
    )]);
    for path in ["/x", "/y"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: selector assignment shadowed local handler: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func second("),
            "{path}: wrong handler cited: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn cross_package_method_call_sites_do_not_contaminate_parameters() {
    let discovery = discover(&[
        ("go.mod", "module example.com/xpkg\n"),
        (
            "a/a.go",
            r#"package a

import "net/http"

type Server struct{}

func (s *Server) register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("GET /a", h)
}

func aHandler(w http.ResponseWriter, r *http.Request) {}
"#,
        ),
        (
            "b/b.go",
            r#"package b

import "net/http"

type Server struct{}

func (s *Server) register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("GET /b", h)
}

func Routes() {
	mux := http.NewServeMux()
	s := &Server{}
	s.register(mux, http.HandlerFunc(bHandler))
}

func bHandler(w http.ResponseWriter, r *http.Request) {}
"#,
        ),
    ]);
    let route_a = find_route(&discovery, Method::Get, "/a");
    assert_eq!(route_a.handler_citation, route_a.operation_citation);
    assert!(route_a.schema_seed_unknown);
    assert!(
        !route_a.handler_citation.snippet.contains("func bHandler("),
        "cross-package call site contaminated parameter: {:?}",
        route_a.handler_citation
    );
    let route_b = find_route(&discovery, Method::Get, "/b");
    assert!(
        route_b.handler_citation.snippet.contains("func bHandler("),
        "own-package call site not resolved: {:?}",
        route_b.handler_citation
    );
    assert!(!route_b.schema_seed_unknown);
}

#[test]
fn reused_middleware_resolves_each_call_site_handler() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type PayloadA struct {
	A string `json:"a"`
}

type PayloadB struct {
	B string `json:"b"`
}

func a(w http.ResponseWriter, r *http.Request) {
	var in PayloadA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func b(w http.ResponseWriter, r *http.Request) {
	var in PayloadB
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func withAuth(next http.Handler) http.Handler { return next }

func routes() {
	mux := http.NewServeMux()
	ha := http.HandlerFunc(a)
	hb := http.HandlerFunc(b)
	mux.Handle("GET /a", withAuth(ha))
	mux.Handle("GET /b", withAuth(hb))
	mux.Handle("GET /a2", withAuth(http.HandlerFunc(a)))
	mux.Handle("GET /b2", withAuth(http.HandlerFunc(b)))
}
"#,
    )]);
    for (path, handler, seed) in [
        ("/a", "a", "PayloadA"),
        ("/b", "b", "PayloadB"),
        ("/a2", "a", "PayloadA"),
        ("/b2", "b", "PayloadB"),
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route
                .handler_citation
                .snippet
                .contains(&format!("func {handler}(")),
            "{path}: wrong handler cited: {:?}",
            route.handler_citation
        );
        assert!(!route.schema_seed_unknown, "{path}");
        assert_eq!(route.schema_seeds, [seed], "{path}");
    }
}

#[test]
fn handler_signature_factory_cites_returned_handler() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type Payload struct {
	Name string `json:"name"`
}

func create(w http.ResponseWriter, r *http.Request) {
	var p Payload
	_ = json.NewDecoder(r.Body).Decode(&p)
}

func factory(w http.ResponseWriter, r *http.Request) http.Handler {
	return http.HandlerFunc(create)
}

func outer(w http.ResponseWriter, r *http.Request) {
	mux := http.NewServeMux()
	mux.Handle("GET /x", factory(w, r))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert!(
        route.handler_citation.snippet.contains("func create("),
        "factory return not traced: {:?}",
        route.handler_citation
    );
    assert!(
        !route.handler_citation.snippet.contains("func factory("),
        "factory itself was cited as the handler: {:?}",
        route.handler_citation
    );
    assert!(!route.schema_seed_unknown);
    assert_eq!(route.schema_seeds, ["Payload"]);
}

#[test]
fn unnamed_and_aliased_handler_signatures_resolve() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type Input struct {
	Name string `json:"name"`
}

func unnamed(http.ResponseWriter, *http.Request) {}

func named(w http.ResponseWriter, r *http.Request) {
	var in Input
	_ = json.NewDecoder(r.Body).Decode(&in)
}

type RW = http.ResponseWriter
type Req = http.Request
type RW2 = RW
type Req2 = Req

func viaAlias(w RW, r *Req) {
	var in Input
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func viaChain(w RW2, r *Req2) {}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /unnamed", http.HandlerFunc(unnamed))
	mux.Handle("GET /named", http.HandlerFunc(named))
	mux.Handle("GET /alias", http.HandlerFunc(viaAlias))
	mux.Handle("GET /chain", http.HandlerFunc(viaChain))
}
"#,
    )]);
    for (path, handler) in [
        ("/unnamed", "unnamed"),
        ("/named", "named"),
        ("/alias", "viaAlias"),
        ("/chain", "viaChain"),
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route
                .handler_citation
                .snippet
                .contains(&format!("func {handler}(")),
            "{path}: handler signature not recognized: {:?}",
            route.handler_citation
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }
    let named = find_route(&discovery, Method::Get, "/named");
    assert_eq!(named.schema_seeds, ["Input"]);
    let alias = find_route(&discovery, Method::Get, "/alias");
    assert_eq!(alias.schema_seeds, ["Input"]);
}

#[test]
fn shadowed_local_and_method_declarations_are_not_call_sites() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type InputA struct {
	A string `json:"a"`
}

type RealInput struct {
	R string `json:"r"`
}

type T struct{}

func register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("GET /shadow-target", h)
}

func (t *T) register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("GET /method-target", h)
}

func real(w http.ResponseWriter, r *http.Request) {
	var in RealInput
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func wire(mux *http.ServeMux) {
	register := func(mux *http.ServeMux, h http.Handler) {
		mux.Handle("GET /shadow-other", h)
	}
	register(mux, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in InputA
		_ = json.NewDecoder(r.Body).Decode(&in)
	}))
}

func routes() {
	mux := http.NewServeMux()
	register(mux, http.HandlerFunc(real))
}
"#,
    )]);
    let target = find_route(&discovery, Method::Get, "/shadow-target");
    assert!(
        target.handler_citation.snippet.contains("func real("),
        "shadowed local call contaminated package function: {:?}",
        target.handler_citation
    );
    assert!(!target.schema_seed_unknown);
    assert_eq!(target.schema_seeds, ["RealInput"]);
    let method_target = find_route(&discovery, Method::Get, "/method-target");
    assert_eq!(
        method_target.handler_citation,
        method_target.operation_citation
    );
    assert!(method_target.schema_seed_unknown);
}

#[test]
fn closure_middleware_traces_captured_handler_argument() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type Payload struct {
	Name string `json:"name"`
}

func create(w http.ResponseWriter, r *http.Request) {
	var p Payload
	_ = json.NewDecoder(r.Body).Decode(&p)
}

func other(w http.ResponseWriter, r *http.Request) {}

func withAuthClosure(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		next.ServeHTTP(w, r)
	})
}

func pickClosure(first, second http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		first.ServeHTTP(w, r)
		second.ServeHTTP(w, r)
	})
}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("POST /auth-closure", withAuthClosure(http.HandlerFunc(create)))
	mux.Handle("POST /closure-multi", pickClosure(http.HandlerFunc(create), http.HandlerFunc(other)))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/auth-closure");
    assert!(
        route.handler_citation.snippet.contains("func create("),
        "closure middleware lost captured handler: {:?}",
        route.handler_citation
    );
    assert!(!route.schema_seed_unknown);
    assert_eq!(route.schema_seeds, ["Payload"]);
    let multi = find_route(&discovery, Method::Post, "/closure-multi");
    assert_eq!(multi.handler_citation, multi.operation_citation);
    assert!(multi.schema_seed_unknown);
    assert!(multi.schema_seeds.is_empty(), "{:?}", multi.schema_seeds);
}

#[test]
fn unicode_identifiers_do_not_break_call_site_scanning() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("GET /x", h)
}

func real(w http.ResponseWriter, r *http.Request) {}

func wire(mux *http.ServeMux) {
	café := "x"
	_ = café
	register(mux, http.HandlerFunc(real))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert!(
        route.handler_citation.snippet.contains("func real("),
        "unicode identifier broke call-site scan: {:?}",
        route.handler_citation
    );
}
