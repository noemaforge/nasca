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

// ---------------------------------------------------------------------------
// Remediation round 4: plain-assign control headers, case-clause bodies,
// range-loop bodies, and wrapper-closure edge cases.
// ---------------------------------------------------------------------------

#[test]
fn plain_assignments_in_control_headers_extend_outer_binding_scope() {
    // NEW-1: a plain `=` in an if/for/switch header writes the OUTER variable
    // and persists after the statement; routes inside and after must see it.
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
	if h = http.HandlerFunc(second); h != nil {
		mux.Handle("GET /if-inner", h)
	}
	mux.Handle("GET /if-after", h)

	h2 := http.HandlerFunc(first)
	for h2 = http.HandlerFunc(second); false; {
		mux.Handle("GET /for-inner", h2)
	}
	mux.Handle("GET /for-after", h2)

	h3 := http.HandlerFunc(first)
	switch h3 = http.HandlerFunc(second); {
	case h3 != nil:
		mux.Handle("GET /switch-inner", h3)
	}
	mux.Handle("GET /switch-after", h3)
}
"#,
    )]);
    for path in [
        "/if-inner",
        "/if-after",
        "/for-inner",
        "/for-after",
        "/switch-inner",
        "/switch-after",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func second("),
            "{path}: plain header assignment did not update outer binding: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func first("),
            "{path}: stale pre-assignment handler cited: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn case_clause_body_bindings_do_not_leak_across_clauses() {
    // NEW-2: a declaration directly in a switch/select case body is scoped to
    // that clause; later clauses and code after the statement see the outer
    // binding.
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes(x int, ch <-chan struct{}) {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
	switch x {
	case 1:
		h := http.HandlerFunc(second)
		mux.Handle("GET /sw-case1", h)
		_ = h
	case 2:
		mux.Handle("GET /sw-case2", h)
	}
	mux.Handle("GET /sw-after", h)

	h2 := http.HandlerFunc(first)
	select {
	case <-ch:
		h2 := http.HandlerFunc(second)
		mux.Handle("GET /sel-case1", h2)
		_ = h2
	default:
		mux.Handle("GET /sel-default", h2)
	}
	mux.Handle("GET /sel-after", h2)

	h3 := http.HandlerFunc(first)
	switch x {
	case 1:
		var h3 = http.HandlerFunc(second)
		_ = h3
	case 2:
		mux.Handle("GET /sw-var-case2", h3)
	}
	mux.Handle("GET /sw-var-after", h3)

	h4 := http.HandlerFunc(first)
	switch x {
	case 1: h4 := http.HandlerFunc(second); mux.Handle("GET /sw-sameline", h4); _ = h4
	case 2:
		mux.Handle("GET /sw-sameline-case2", h4)
	}
	mux.Handle("GET /sw-sameline-after", h4)
}
"#,
    )]);
    for path in ["/sw-case1", "/sel-case1", "/sw-sameline"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func second("),
            "{path}: clause-local binding not resolved: {:?}",
            route.handler_citation
        );
    }
    for path in [
        "/sw-case2",
        "/sw-after",
        "/sel-default",
        "/sel-after",
        "/sw-var-case2",
        "/sw-var-after",
        "/sw-sameline-case2",
        "/sw-sameline-after",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: clause-body binding leaked out of its clause: {:?}",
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
fn range_loop_bodies_are_scanned_for_slice_map_and_struct_ranges() {
    // NEW-3: a `for ... range` header without a `;` must not consume the loop
    // body when computing the initializer, so body bindings are recorded.
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()
	h := http.HandlerFunc(first)
	for i := 0; i < 1; i++ {
		h := http.HandlerFunc(second)
		mux.Handle("GET /inner", h)
	}
	mux.Handle("GET /after", h)

	h2 := http.HandlerFunc(first)
	for _, v := range []int{1} {
		_ = v
		h2 := http.HandlerFunc(second)
		mux.Handle("GET /inner-range-slice", h2)
	}
	mux.Handle("GET /after-range-slice", h2)

	h3 := http.HandlerFunc(first)
	for k, v := range map[string]int{"a": 1} {
		_, _ = k, v
		h3 := http.HandlerFunc(second)
		mux.Handle("GET /inner-range-map", h3)
	}
	mux.Handle("GET /after-range-map", h3)

	h4 := http.HandlerFunc(first)
	for _, v := range []struct{ A int }{{A: 1}} {
		_ = v
		h4 := http.HandlerFunc(second)
		mux.Handle("GET /inner-range-struct", h4)
	}
	mux.Handle("GET /after-range-struct", h4)

	h5 := http.HandlerFunc(first)
	for _, h5 := range []http.Handler{http.HandlerFunc(second)} {
		mux.Handle("GET /range-header-var", h5)
	}
	mux.Handle("GET /range-header-var-after", h5)
}
"#,
    )]);
    for path in [
        "/inner",
        "/inner-range-slice",
        "/inner-range-map",
        "/inner-range-struct",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func second("),
            "{path}: binding inside range/for body was not scanned: {:?}",
            route.handler_citation
        );
    }
    for path in [
        "/after",
        "/after-range-slice",
        "/after-range-map",
        "/after-range-struct",
        "/range-header-var-after",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: outer binding not restored after loop: {:?}",
            route.handler_citation
        );
    }
    let range_var = find_route(&discovery, Method::Get, "/range-header-var");
    assert_eq!(
        range_var.handler_citation, range_var.operation_citation,
        "range variable over a composite is not a static handler: {:?}",
        range_var.handler_citation
    );
    assert!(range_var.schema_seed_unknown);
}

#[test]
fn labeled_switch_and_labeled_if_body_routes_resolve_their_header_bindings() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
	i := 0
Loop: if h := http.HandlerFunc(second); h != nil && i < 1 {
		i++
		mux.Handle("GET /labif-inner", h)
	}
	mux.Handle("GET /labif-after", h)

	h2 := http.HandlerFunc(first)
SwitchLabel: switch h2 := http.HandlerFunc(second); {
	case h2 != nil:
		mux.Handle("GET /labswitch-inner", h2)
	}
	mux.Handle("GET /labswitch-after", h2)
}
"#,
    )]);
    let inner_if = find_route(&discovery, Method::Get, "/labif-inner");
    assert!(
        inner_if.handler_citation.snippet.contains("func second("),
        "labeled if body lost its header binding: {:?}",
        inner_if.handler_citation
    );
    let inner_switch = find_route(&discovery, Method::Get, "/labswitch-inner");
    assert!(
        inner_switch
            .handler_citation
            .snippet
            .contains("func second("),
        "labeled switch body lost its header binding: {:?}",
        inner_switch.handler_citation
    );
    for path in ["/labif-after", "/labswitch-after"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: labeled header binding leaked past its statement: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn multiline_lhs_assignment_records_every_name() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

type S struct{ handler http.Handler }

func a(w http.ResponseWriter, r *http.Request) {}
func b(w http.ResponseWriter, r *http.Request) {}

func getA() http.Handler { return http.HandlerFunc(a) }
func getB() http.Handler { return http.HandlerFunc(b) }
func pair() (http.Handler, http.Handler) {
	return http.HandlerFunc(a), http.HandlerFunc(b)
}

func routes() {
	mux := http.NewServeMux()
	s := &S{}
	h := http.HandlerFunc(b)
	h,
		s.handler = getA(), getB()
	mux.Handle("GET /multiline-assign", h)

	h2 := http.HandlerFunc(b)
	h2,
		s.handler = getA(), getB()
	mux.Handle("GET /multiline-decl-assign", h2)

	var h3 http.Handler = http.HandlerFunc(b)
	h3,
		h4 := pair()
	mux.Handle("GET /multiline-multi-decl-1", h3)
	mux.Handle("GET /multiline-multi-decl-2", h4)

	h6,
		h7 := pair()
	mux.Handle("GET /multiline-decl-1", h6)
	mux.Handle("GET /multiline-decl-2", h7)
}
"#,
    )]);
    for path in ["/multiline-assign", "/multiline-decl-assign"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func a("),
            "{path}: multiline LHS assignment lost its first name: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func b("),
            "{path}: stale pre-assignment handler cited: {:?}",
            route.handler_citation
        );
    }
    for (path, expected) in [
        ("/multiline-multi-decl-1", "func a("),
        ("/multiline-multi-decl-2", "func b("),
        ("/multiline-decl-1", "func a("),
        ("/multiline-decl-2", "func b("),
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains(expected),
            "{path}: multiline LHS `:=` lost its name binding: {:?}",
            route.handler_citation
        );
    }
}

#[test]
fn wrapper_closure_composite_literal_field_key_is_not_delegation() {
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

type Key struct{ next int }

func a(w http.ResponseWriter, r *http.Request) {}

func wrapFieldKey(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_ = Key{next: 1}
	})
}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /fieldkey", wrapFieldKey(http.HandlerFunc(a)))
}
"#,
    )]);
    let route = find_route(&discovery, Method::Get, "/fieldkey");
    assert_eq!(
        route.handler_citation, route.operation_citation,
        "composite-literal field key must not count as delegation: {:?}",
        route.handler_citation
    );
    assert!(
        !route.handler_citation.snippet.contains("func a("),
        "field-key false delegation cited handler a: {:?}",
        route.handler_citation
    );
    assert!(route.schema_seed_unknown);
}

#[test]
fn shared_wrapper_closure_resolves_each_route_independently() {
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

type PayloadC struct {
	C string `json:"c"`
}

func a(w http.ResponseWriter, r *http.Request) {
	var in PayloadA
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func b(w http.ResponseWriter, r *http.Request) {
	var in PayloadB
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
	mux.Handle("GET /a", closureBoth(http.HandlerFunc(a)))
	mux.Handle("GET /b", closureBoth(http.HandlerFunc(b)))
}
"#,
    )]);
    let route_a = find_route(&discovery, Method::Get, "/a");
    assert!(
        route_a.handler_citation.snippet.contains("func a("),
        "shared wrapper closure lost handler a: {:?}",
        route_a.handler_citation
    );
    assert_eq!(route_a.schema_seeds, ["PayloadA", "PayloadC"]);
    assert!(!route_a.schema_seed_unknown);
    let route_b = find_route(&discovery, Method::Get, "/b");
    assert!(
        route_b.handler_citation.snippet.contains("func b("),
        "shared wrapper closure lost handler b: {:?}",
        route_b.handler_citation
    );
    assert_eq!(route_b.schema_seeds, ["PayloadB", "PayloadC"]);
    assert!(!route_b.schema_seed_unknown);
}

#[test]
fn grouped_type_declarations_and_cross_file_aliased_imports_resolve() {
    let discovery = discover(&[
        ("go.mod", "module example.com/app\n"),
        (
            "main.go",
            r#"package main

import (
	"net/http"

	nh "example.com/app/fake/http"
)

type (
	GroupedRW  = http.ResponseWriter
	GroupedReq = *http.Request
	GroupedDef http.ResponseWriter
	ParenRW    = (http.ResponseWriter)
	ParenReq   = (*http.Request)
)

func groupedAlias(w GroupedRW, r GroupedReq) {}

func groupedDef(w GroupedDef, r *http.Request) {}

func crossFile(w CrossRW, r CrossReq) {}

func aliasedImport(w http.ResponseWriter, r *http.Request) {}

func parenAlias(w ParenRW, r ParenReq) {}

func routes() {
	mux := http.NewServeMux()
	mux.Handle("GET /grouped-alias", http.HandlerFunc(groupedAlias))
	mux.Handle("GET /grouped-def", http.HandlerFunc(groupedDef))
	mux.Handle("GET /cross-file", http.HandlerFunc(crossFile))
	mux.Handle("GET /aliased-import", http.HandlerFunc(aliasedImport))
	mux.Handle("GET /paren-alias", http.HandlerFunc(parenAlias))
}
"#,
        ),
        (
            "types.go",
            r#"package main

import nh "net/http"

type CrossRW = nh.ResponseWriter
type CrossReq = *nh.Request
"#,
        ),
    ]);
    for path in [
        "/grouped-alias",
        "/cross-file",
        "/aliased-import",
        "/paren-alias",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func "),
            "{path}: valid aliased handler signature failed closed: {:?}",
            route.handler_citation
        );
        assert_ne!(
            route.handler_citation, route.operation_citation,
            "{path}: valid aliased handler signature fell back to operation: {:?}",
            route.handler_citation
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }
    let defined = find_route(&discovery, Method::Get, "/grouped-def");
    assert_eq!(
        defined.handler_citation, defined.operation_citation,
        "defined type in grouped declaration must not be treated as alias: {:?}",
        defined.handler_citation
    );
    assert!(defined.schema_seed_unknown);
}
