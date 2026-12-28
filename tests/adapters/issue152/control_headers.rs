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
fn control_header_scope_skips_func_and_composite_literal_braces() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
	if h := func() http.Handler { return http.HandlerFunc(second) }(); h != nil {
		mux.Handle("GET /iife", h)
	}
	mux.Handle("GET /iife-after", h)

	h2 := http.HandlerFunc(first)
	for h2 := func() http.Handler { return http.HandlerFunc(second) }(); h2 != nil; {
		mux.Handle("GET /foriife", h2)
		break
	}
	mux.Handle("GET /foriife-after", h2)

	h3 := http.HandlerFunc(first)
	switch h3 := func() http.Handler { return http.HandlerFunc(second) }(); {
	case h3 != nil:
		mux.Handle("GET /switchiife", h3)
	}
	mux.Handle("GET /switchiife-after", h3)

	h4 := http.HandlerFunc(first)
	for _, h4 := range []http.Handler{http.HandlerFunc(second)} {
		mux.Handle("GET /rangecomp", h4)
	}
	mux.Handle("GET /rangecomp-after", h4)
}
"#,
    )]);
    for path in ["/iife", "/foriife", "/switchiife", "/rangecomp"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            !route.handler_citation.snippet.contains("func first("),
            "{path}: header literal brace truncated scope and leaked outer handler: {:?}",
            route.handler_citation
        );
    }
    for path in [
        "/iife-after",
        "/foriife-after",
        "/switchiife-after",
        "/rangecomp-after",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: outer binding not restored after header scope: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn labeled_same_line_control_headers_do_not_leak_scope() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
Loop: for h := http.HandlerFunc(second); h != nil; {
		mux.Handle("GET /labfor-inner", h)
		break Loop
	}
	mux.Handle("GET /labfor-after", h)

	h2 := http.HandlerFunc(first)
	i := 0
Loop2: if h2 := http.HandlerFunc(second); h2 != nil && i < 1 {
		i++
		goto Loop2
	}
	mux.Handle("GET /labif-after", h2)
}
"#,
    )]);
    let inner = find_route(&discovery, Method::Get, "/labfor-inner");
    assert!(
        inner.handler_citation.snippet.contains("func second("),
        "labeled for body lost its header binding: {:?}",
        inner.handler_citation
    );
    for path in ["/labfor-after", "/labif-after"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: labeled header binding leaked past its statement: {:?}",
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
fn wrapper_closure_seeds_merge_with_delegated_handler() {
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

type PayloadC struct {
	C string `json:"c"`
}

func a(w http.ResponseWriter, r *http.Request) {
	var in PayloadA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func closureBoth(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in PayloadC
		_ = json.NewDecoder(r.Body).Decode(&in)
		next.ServeHTTP(w, r)
	})
}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /both", closureBoth(http.HandlerFunc(a)))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/both");
    assert!(
        route.handler_citation.snippet.contains("func a("),
        "wrapper closure delegation lost handler citation: {:?}",
        route.handler_citation
    );
    assert!(!route.schema_seed_unknown);
    assert_eq!(route.schema_seeds, ["PayloadA", "PayloadC"]);
}

#[test]
fn nested_same_wrapper_chain_resolves_without_false_cycle() {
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

func a(w http.ResponseWriter, r *http.Request) {
	var in PayloadA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func withAuth(next http.Handler) http.Handler { return next }

func wrapTwice(next http.Handler) http.Handler { return withAuth(withAuth(next)) }

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /twice", wrapTwice(http.HandlerFunc(a)))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/twice");
    assert!(
        route.handler_citation.snippet.contains("func a("),
        "nested wrapper chain hit false cycle: {:?}",
        route.handler_citation
    );
    assert!(!route.schema_seed_unknown);
    assert_eq!(route.schema_seeds, ["PayloadA"]);
}

#[test]
fn select_case_binding_does_not_leak_into_default_clause() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}

func routes(ch <-chan http.Handler) {
	mux := http.NewServeMux()
	h := http.HandlerFunc(first)
	select {
	case h := <-ch:
		_ = h
	default:
		mux.Handle("GET /sel", h)
	}
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/sel");
    assert!(
        route.handler_citation.snippet.contains("func first("),
        "select case binding leaked into default clause: {:?}",
        route.handler_citation
    );
    assert!(!route.schema_seed_unknown);
}

#[test]
fn mixed_lhs_selector_assignment_updates_other_bindings() {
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

type S struct{ handler http.Handler }

func a(w http.ResponseWriter, r *http.Request) {
	var in PayloadA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func b(w http.ResponseWriter, r *http.Request) {
	var in PayloadB
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func getA() http.Handler { return http.HandlerFunc(a) }

func routes() {
	mux := http.NewServeMux()
	s := &S{}

	var h http.Handler = http.HandlerFunc(b)
	h, s.handler = getA(), http.HandlerFunc(b)
	mux.Handle("GET /mix-assign", h)

	var h2 http.Handler = http.HandlerFunc(b)
	s.handler, h2 = http.HandlerFunc(b), getA()
	mux.Handle("GET /mix-assign2", h2)
}
"#,
    )]);
    for path in ["/mix-assign", "/mix-assign2"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func a("),
            "{path}: mixed-LHS assignment left stale binding: {:?}",
            route.handler_citation
        );
        assert!(!route.schema_seed_unknown, "{path}");
        assert_eq!(route.schema_seeds, ["PayloadA"], "{path}");
    }
}

#[test]
fn handler_signature_resolution_rejects_generics_defined_types_and_wrong_http_types() {
    let discovery = discover(&[
        ("go.mod", "module example.com/app\n"),
        (
            "main.go",
            r#"package main

import (
	"encoding/json"
	"net/http"

	nothttp "example.com/app/fake/http"
)

type Payload struct {
	Name string `json:"name"`
}

func real(w http.ResponseWriter, r *http.Request) {
	var in Payload
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func genericHandler[T any](w http.ResponseWriter, r *http.Request) {}

type RW http.ResponseWriter

func definedWriter(w RW, r *http.Request) {}

func valueRequest(w http.ResponseWriter, r http.Request) {}

func wrongImport(w nothttp.ResponseWriter, r *nothttp.Request) {}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /real", http.HandlerFunc(real))
	mux.HandleFunc("GET /g-bare", genericHandler)
	mux.Handle("GET /g-wrapped", http.HandlerFunc(genericHandler))
	mux.Handle("GET /defined", http.HandlerFunc(definedWriter))
	mux.Handle("GET /value-req", http.HandlerFunc(valueRequest))
	mux.Handle("GET /wrong-import", http.HandlerFunc(wrongImport))
	mux.Handle("GET /fake-http", http.HandlerFunc(fakeHTTP))
}
"#,
        ),
        (
            "fake.go",
            r#"package main

import http "example.com/app/fake/http"

func fakeHTTP(w http.ResponseWriter, r *http.Request) {}
"#,
        ),
    ]);
    let real = find_route(&discovery, Method::Get, "/real");
    assert!(
        real.handler_citation.snippet.contains("func real("),
        "valid handler no longer resolves: {:?}",
        real.handler_citation
    );
    assert!(!real.schema_seed_unknown);
    assert_eq!(real.schema_seeds, ["Payload"]);
    for path in [
        "/g-bare",
        "/g-wrapped",
        "/defined",
        "/value-req",
        "/wrong-import",
        "/fake-http",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.handler_citation, route.operation_citation,
            "{path}: invalid handler signature must fail closed: {:?}",
            route.handler_citation
        );
        assert!(route.schema_seed_unknown, "{path}");
    }
}
