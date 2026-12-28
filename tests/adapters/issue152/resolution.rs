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

use nasca::core::discovery::Method;

use super::helpers::*;

#[test]
fn method_value_handler_resolves_its_own_receiver() {
    let discovery = fixture();
    let route = find_route(&discovery, Method::Post, "/works/{work}/publish");
    assert_eq!(route.handler_citation.file, "internal/httpapi/publish.go");
    assert!(
        route
            .handler_citation
            .snippet
            .contains("func (a *api) publish"),
        "wrong owner cited: {:?}",
        route.handler_citation
    );
}

#[test]
fn local_handler_traces_through_wrapper_and_parameter_bindings() {
    let discovery = fixture();
    let route = find_route(&discovery, Method::Post, "/works/{work}/questions");
    assert_eq!(route.handler_citation.file, "internal/httpapi/questions.go");
    assert!(
        route
            .handler_citation
            .snippet
            .contains("func (h *QuestionAPI) create"),
        "wrong owner cited: {:?}",
        route.handler_citation
    );
    // The handler body's decode target must follow the resolved handler.
    assert_eq!(route.schema_seeds, ["QuestionInput"]);
    assert!(!route.schema_seed_unknown);
}

#[test]
fn handler_parameter_traces_through_factory_return_values() {
    let discovery = fixture();
    let route = find_route(
        &discovery,
        Method::Post,
        "/works/{work}/sessions/{session}/atlas/detail",
    );
    assert_eq!(route.handler_citation.file, "internal/httpapi/atlas.go");
    assert!(
        route
            .handler_citation
            .snippet
            .contains("func (a *AtlasAPI) createDetail"),
        "wrong owner cited: {:?}",
        route.handler_citation
    );
}

#[test]
fn same_named_method_on_another_type_is_never_cited_for_a_method_value() {
    let discovery = fixture();
    let route = find_route(&discovery, Method::Post, "/works");
    assert_eq!(route.handler_citation.file, "internal/httpapi/works.go");
    assert!(
        route
            .handler_citation
            .snippet
            .contains("func (a *api) create"),
        "wrong owner cited: {:?}",
        route.handler_citation
    );
}

#[test]
fn qualified_gate_parameter_does_not_match_local_gate_method() {
    let discovery = fixture();
    let route = find_route(
        &discovery,
        Method::Get,
        "/works/{work}/sessions/{session}/gate",
    );
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(
        !route
            .handler_citation
            .snippet
            .contains("func (g *Gate) Check"),
        "wrong local owner cited: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
}

#[test]
fn initless_local_handler_does_not_fall_through_to_package_func() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func handler(w http.ResponseWriter, r *http.Request) {}

func debugHandler(w http.ResponseWriter, r *http.Request) {}

func routes(debug bool) {
	var handler http.Handler
	if debug {
		handler = http.HandlerFunc(debugHandler)
	}
	mux := http.NewServeMux()
	mux.Handle("GET /x", handler)
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(
        !route.handler_citation.snippet.contains("func handler("),
        "init-less local fell through to package func: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
}

#[test]
fn initless_local_shadow_blocks_parameter_type_inference() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

type api struct{}

func (a *api) publish(w http.ResponseWriter, r *http.Request) {}

type Other struct{}

func (o *Other) publish(w http.ResponseWriter, r *http.Request) {}

func routes(h *api, cond bool) {
	mux := http.NewServeMux()
	if cond {
		var h *Other
		mux.HandleFunc("GET /x", h.publish)
	}
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(
        !route
            .handler_citation
            .snippet
            .contains("func (a *api) publish"),
        "init-less shadow fell through to parameter type: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
}

#[test]
fn interface_typed_method_value_does_not_match_local_handler_type() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

type Handler struct{}

func (h *Handler) ServeHTTP(w http.ResponseWriter, r *http.Request) {}

func routes(h http.Handler) {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /x", h.ServeHTTP)
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(
        !route
            .handler_citation
            .snippet
            .contains("func (h *Handler) ServeHTTP"),
        "interface-typed receiver matched a local type: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
}

#[test]
fn imported_package_typed_receivers_do_not_match_local_same_named_type() {
    let discovery = discover(&[
        ("go.mod", "module example.com/app\n"),
        (
            "other/server.go",
            r#"package other

import "net/http"

type Server struct{}

func (s *Server) Publish(w http.ResponseWriter, r *http.Request) {}
"#,
        ),
        (
            "main.go",
            r#"package main

import (
	"net/http"

	"example.com/app/other"
)

type Server struct{}

func (s *Server) Publish(w http.ResponseWriter, r *http.Request) {}

func fromVar(s *other.Server) {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /var", s.Publish)
}

func fromComposite() {
	s := &other.Server{}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /composite", s.Publish)
}
"#,
        ),
    ]);
    for path in ["/var", "/composite"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(route.handler_citation, route.operation_citation, "{path}");
        assert!(
            !route
                .handler_citation
                .snippet
                .contains("func (s *Server) Publish"),
            "imported receiver matched a local type for {path}: {:?}",
            route.handler_citation
        );
        assert!(route.schema_seed_unknown, "{path}");
    }
}

#[test]
fn multi_handler_arg_wrapper_resolves_returned_argument() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func fallback(w http.ResponseWriter, r *http.Request) {}

func real(w http.ResponseWriter, r *http.Request) {}

func pick(first, second http.Handler) http.Handler {
	return second
}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /x", pick(http.HandlerFunc(fallback), http.HandlerFunc(real)))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert!(
        route.handler_citation.snippet.contains("func real("),
        "wrapper returned second arg but first was cited: {:?}",
        route.handler_citation
    );
    assert!(
        !route.handler_citation.snippet.contains("func fallback("),
        "wrapper cited the wrong argument: {:?}",
        route.handler_citation
    );
}

#[test]
fn multi_handler_arg_wrapper_with_ambiguous_return_fails_closed() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func fallback(w http.ResponseWriter, r *http.Request) {}

func real(w http.ResponseWriter, r *http.Request) {}

func pickBoth(first, second http.Handler, flag bool) http.Handler {
	if flag {
		return first
	}
	return second
}

func pickNil(first, second http.Handler) http.Handler {
	return nil
}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /ambiguous", pickBoth(http.HandlerFunc(fallback), http.HandlerFunc(real), true))
	mux.Handle("GET /nil", pickNil(http.HandlerFunc(fallback), http.HandlerFunc(real)))
}
"#,
    )]);
    for path in ["/ambiguous", "/nil"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(route.handler_citation, route.operation_citation, "{path}");
        assert!(route.schema_seed_unknown, "{path}");
    }
}

#[test]
fn middleware_with_local_handler_traces_through() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func withAuth(next http.Handler) http.Handler {
	return next
}

func buildCreate() http.Handler {
	return http.HandlerFunc(create)
}

func create(w http.ResponseWriter, r *http.Request) {}

func routes() {
	create := buildCreate()
	mux := http.NewServeMux()
	mux.Handle("POST /x", withAuth(create))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/x");
    assert!(
        route.handler_citation.snippet.contains("func create("),
        "middleware wrapping a local did not trace through: {:?}",
        route.handler_citation
    );
    assert!(
        !route.handler_citation.snippet.contains("func withAuth("),
        "middleware itself was cited as the handler: {:?}",
        route.handler_citation
    );
}

#[test]
fn middleware_with_parameter_handler_traces_through() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func withAuth(next http.Handler) http.Handler {
	return next
}

func register(mux *http.ServeMux, create http.Handler) {
	mux.Handle("POST /y", withAuth(create))
}

func wire() {
	mux := http.NewServeMux()
	register(mux, http.HandlerFunc(actual))
}

func actual(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/y");
    assert!(
        route.handler_citation.snippet.contains("func actual("),
        "middleware wrapping a parameter did not trace through: {:?}",
        route.handler_citation
    );
    assert!(
        !route.handler_citation.snippet.contains("func withAuth("),
        "middleware itself was cited as the handler: {:?}",
        route.handler_citation
    );
}

#[test]
fn conflicting_closures_across_call_sites_fail_closed() {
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

type InputB struct {
	B string `json:"b"`
}

func register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("POST /x", h)
}

func wire(mux *http.ServeMux) {
	register(mux, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in InputA
		_ = json.NewDecoder(r.Body).Decode(&in)
	}))
	register(mux, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in InputB
		_ = json.NewDecoder(r.Body).Decode(&in)
	}))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(route.schema_seed_unknown);
    assert!(route.schema_seeds.is_empty(), "{:?}", route.schema_seeds);
}

#[test]
fn conflicting_closures_across_return_paths_fail_closed() {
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

type InputB struct {
	B string `json:"b"`
}

func newHandler(flag bool) http.Handler {
	if flag {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			var in InputA
			_ = json.NewDecoder(r.Body).Decode(&in)
		})
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in InputB
		_ = json.NewDecoder(r.Body).Decode(&in)
	})
}

func routes() {
	mux := http.NewServeMux()
	h := newHandler(true)
	mux.Handle("POST /x", h)
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(route.schema_seed_unknown);
    assert!(route.schema_seeds.is_empty(), "{:?}", route.schema_seeds);
}

#[test]
fn closure_and_decl_mix_across_return_paths_fails_closed() {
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

type InputB struct {
	B string `json:"b"`
}

func declared(w http.ResponseWriter, r *http.Request) {
	var in InputA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func mixed(flag bool) http.Handler {
	if flag {
		return http.HandlerFunc(declared)
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in InputB
		_ = json.NewDecoder(r.Body).Decode(&in)
	})
}

func routes() {
	mux := http.NewServeMux()
	h := mixed(true)
	mux.Handle("POST /x", h)
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(
        !route.handler_citation.snippet.contains("func declared("),
        "decl silently won over closure: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
    assert!(route.schema_seeds.is_empty(), "{:?}", route.schema_seeds);
}

#[test]
fn closure_and_decl_mix_across_call_sites_fails_closed() {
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

type InputB struct {
	B string `json:"b"`
}

func declared(w http.ResponseWriter, r *http.Request) {
	var in InputA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func register(mux *http.ServeMux, h http.Handler) {
	mux.Handle("POST /x", h)
}

func wire(mux *http.ServeMux) {
	register(mux, http.HandlerFunc(declared))
	register(mux, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in InputB
		_ = json.NewDecoder(r.Body).Decode(&in)
	}))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(
        !route.handler_citation.snippet.contains("func declared("),
        "decl silently won over closure: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
    assert!(route.schema_seeds.is_empty(), "{:?}", route.schema_seeds);
}

#[test]
fn reassigned_local_handler_resolves_latest_write() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}

func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	handler := first
	handler = second
	mux := http.NewServeMux()
	mux.HandleFunc("GET /x", handler)
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/x");
    assert!(
        route.handler_citation.snippet.contains("func second("),
        "reassigned local did not resolve its latest write: {:?}",
        route.handler_citation
    );
}

#[test]
fn inline_closure_keeps_body_seeds_without_unknown_seed() {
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

func routes() {
	mux := http.NewServeMux()
	mux.HandleFunc("POST /x", func(w http.ResponseWriter, r *http.Request) {
		var payload Payload
		_ = json.NewDecoder(r.Body).Decode(&payload)
	})
}
"#,
    )]);
    let route = find_route(&discovery, Method::Post, "/x");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(!route.schema_seed_unknown);
    assert_eq!(route.schema_seeds, ["Payload"]);
}
