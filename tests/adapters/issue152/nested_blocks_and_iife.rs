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
// Remediation round 5: Unicode byte safety, nested plain-write scope, and
// multiline-LHS control headers.
// ---------------------------------------------------------------------------

#[test]
fn unicode_identifiers_before_declarations_do_not_panic() {
    // NEW-1: scanning a case-clause body for declarations must not slice the
    // masked source at a non-char boundary when earlier identifiers are
    // non-ASCII (in the function body, a case expression, or a clause body).
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}
func ünicode(w http.ResponseWriter, r *http.Request) {}

func routes(x int) {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
	π := 1
	_ = π
	h2 := http.HandlerFunc(second)
	mux.Handle("GET /unicode-plain", h2)

	switch x {
	case π:
		café := 1
		_ = café
		h3 := http.HandlerFunc(second)
		mux.Handle("GET /unicode-case", h3)
	case 2:
		mux.Handle("GET /unicode-case2", h)
	}

	select {
	case <-make(chan struct{}):
		δ := 1
		_ = δ
		h4 := http.HandlerFunc(second)
		mux.Handle("GET /unicode-select", h4)
	default:
		mux.Handle("GET /unicode-default", h)
	}

	mux.Handle("GET /unicode-handler", http.HandlerFunc(ünicode))
}
"#,
    )]);
    for path in ["/unicode-plain", "/unicode-case", "/unicode-select"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func second("),
            "{path}: unicode identifier broke declaration scope scanning: {:?}",
            route.handler_citation
        );
    }
    for path in ["/unicode-case2", "/unicode-default"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: clause-local declaration leaked: {:?}",
            route.handler_citation
        );
    }
    let unicode_handler = find_route(&discovery, Method::Get, "/unicode-handler");
    assert_eq!(
        unicode_handler.handler_citation, unicode_handler.operation_citation,
        "non-ASCII handler name must fail closed: {:?}",
        unicode_handler.handler_citation
    );
    assert!(unicode_handler.schema_seed_unknown);
}

#[test]
fn plain_writes_in_nested_blocks_update_outer_binding() {
    // NEW-2: an unconditional plain write updates the outer binding even when
    // nested in a loop body, plain block, or case clause; the written value is
    // visible to later uses after the enclosing block closes.
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()

	// Control-header write nested inside a loop body.
	h := http.HandlerFunc(first)
	for i := 0; i < 1; i++ {
		if h = http.HandlerFunc(second); h != nil {
			mux.Handle("GET /nested-if-inner", h)
		}
	}
	mux.Handle("GET /nested-if-after", h)

	// Control-header write nested inside a plain block.
	h2 := http.HandlerFunc(first)
	{
		if h2 = http.HandlerFunc(second); true {
			_ = h2
		}
	}
	mux.Handle("GET /nested-header-block-after", h2)

	// Plain block write.
	h3 := http.HandlerFunc(first)
	{
		h3 = http.HandlerFunc(second)
	}
	mux.Handle("GET /block-after", h3)

	// Plain write directly in a loop body.
	h4 := http.HandlerFunc(first)
	for i := 0; i < 1; i++ {
		h4 = http.HandlerFunc(second)
	}
	mux.Handle("GET /for-body-after", h4)

	// Plain write in a switch case body.
	h5 := http.HandlerFunc(first)
	switch 1 {
	case 1:
		h5 = http.HandlerFunc(second)
	}
	mux.Handle("GET /case-assign-after", h5)

	// A write inside an if/else branch is conditional and stays branch-local:
	// uses after the branch keep the earlier binding.
	h6 := http.HandlerFunc(first)
	if cond := true; cond {
		h6 = http.HandlerFunc(second)
	}
	mux.Handle("GET /if-body-conditional", h6)
}
"#,
    )]);
    for path in [
        "/nested-if-inner",
        "/nested-if-after",
        "/nested-header-block-after",
        "/block-after",
        "/for-body-after",
        "/case-assign-after",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func second("),
            "{path}: nested plain write did not update outer binding: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func first("),
            "{path}: stale pre-write handler cited: {:?}",
            route.handler_citation
        );
    }
    let conditional = find_route(&discovery, Method::Get, "/if-body-conditional");
    assert!(
        conditional.handler_citation.snippet.contains("func first("),
        "conditional branch write must stay branch-local: {:?}",
        conditional.handler_citation
    );
    assert!(
        !conditional
            .handler_citation
            .snippet
            .contains("func second("),
        "conditional branch write escaped its branch: {:?}",
        conditional.handler_citation
    );
}

#[test]
fn func_literal_writes_only_propagate_for_synchronous_iife() {
    // Round-6 M1: a write inside a func literal must not leak to the outer
    // binding unless the literal is invoked synchronously at its site. Defer,
    // goroutine and callback literals may run later, never, or concurrently;
    // only a plain IIFE runs before the next statement.
    let discovery = discover(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type FirstInput struct {
	Name string `json:"name"`
}

type SecondInput struct {
	ID int `json:"id"`
}

func first(w http.ResponseWriter, r *http.Request) {
	var in FirstInput
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func second(w http.ResponseWriter, r *http.Request) {
	var in SecondInput
	_ = json.NewDecoder(r.Body).Decode(&in)
}

func register(f func()) {}

func routes() {
	mux := http.NewServeMux()

	d := http.HandlerFunc(first)
	defer func() { d = http.HandlerFunc(second) }()
	mux.Handle("GET /deferred", d)

	e := http.HandlerFunc(first)
	go func() { e = http.HandlerFunc(second) }()
	mux.Handle("GET /goroutine", e)

	h := http.HandlerFunc(first)
	register(func() { h = http.HandlerFunc(second) })
	mux.Handle("GET /callback", h)

	i := http.HandlerFunc(first)
	func() { i = http.HandlerFunc(second) }()
	mux.Handle("GET /iife", i)

	j := http.HandlerFunc(first)
	(func() { j = http.HandlerFunc(second) })()
	mux.Handle("GET /paren-iife", j)
}
"#,
    )]);
    for path in ["/deferred", "/goroutine", "/callback"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: func-literal write leaked out of a non-synchronous literal: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func second("),
            "{path}: cited a handler the literal may never assign: {:?}",
            route.handler_citation
        );
        assert_eq!(route.schema_seeds, ["FirstInput"], "{path}");
        assert!(!route.schema_seed_unknown, "{path}");
    }
    let iife = find_route(&discovery, Method::Get, "/iife");
    assert!(
        iife.handler_citation.snippet.contains("func second("),
        "synchronous IIFE write must still update the outer binding: {:?}",
        iife.handler_citation
    );
    assert_eq!(iife.schema_seeds, ["SecondInput"]);
    assert!(!iife.schema_seed_unknown);

    // A parenthesized IIFE is conservatively treated as non-synchronous
    // (documented leftover); this pins the behavior so it cannot flip
    // silently.
    let paren = find_route(&discovery, Method::Get, "/paren-iife");
    assert!(
        paren.handler_citation.snippet.contains("func first("),
        "parenthesized IIFE is documented as non-synchronous: {:?}",
        paren.handler_citation
    );
    assert_eq!(paren.schema_seeds, ["FirstInput"]);
    assert!(!paren.schema_seed_unknown);
}

#[test]
fn multiline_lhs_control_headers_scope_and_scan_range_bodies() {
    // NEW-3: a gofmt-preserved multiline LHS list in an if/for/switch header
    // must still find its control keyword, scope the declaration to the
    // statement, and cap a range initializer at the loop body.
    let discovery = discover(&[(
        "main.go",
        r#"package main

import "net/http"

func first(w http.ResponseWriter, r *http.Request) {}
func second(w http.ResponseWriter, r *http.Request) {}

func routes() {
	mux := http.NewServeMux()

	h := http.HandlerFunc(first)
	if x,
		h := 1, http.HandlerFunc(second); x > 0 {
		mux.Handle("GET /ml-if-in", h)
	}
	mux.Handle("GET /ml-if-after", h)

	h2 := http.HandlerFunc(first)
	for x,
		h2 := 1, http.HandlerFunc(second); x < 1; x++ {
		mux.Handle("GET /ml-for-in", h2)
	}
	mux.Handle("GET /ml-for-after", h2)

	h3 := http.HandlerFunc(first)
	switch x,
		h3 := 1, http.HandlerFunc(second); x {
	case 1:
		mux.Handle("GET /ml-switch-in", h3)
	}
	mux.Handle("GET /ml-switch-after", h3)

	h4 := http.HandlerFunc(first)
	for x,
		y := range []int{1} {
		_ = x
		_ = y
		h4 := http.HandlerFunc(second)
		mux.Handle("GET /ml-range-inner", h4)
	}
	mux.Handle("GET /ml-range-after", h4)
}
"#,
    )]);
    for path in [
        "/ml-if-in",
        "/ml-for-in",
        "/ml-switch-in",
        "/ml-range-inner",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func second("),
            "{path}: multiline-LHS header binding not resolved: {:?}",
            route.handler_citation
        );
    }
    for path in [
        "/ml-if-after",
        "/ml-for-after",
        "/ml-switch-after",
        "/ml-range-after",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.handler_citation.snippet.contains("func first("),
            "{path}: multiline-LHS header binding leaked past its scope: {:?}",
            route.handler_citation
        );
        assert!(
            !route.handler_citation.snippet.contains("func second("),
            "{path}: wrong handler cited: {:?}",
            route.handler_citation
        );
    }
}
