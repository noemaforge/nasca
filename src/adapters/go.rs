//! Go adapter for `net/http` (`http.ServeMux`) and `chi` routers.
//!
//! # Scope
//!
//! Go HTTP servers register handlers either on the standard library
//! [`http.ServeMux`] or on a `chi` router:
//!
//! ```go
//! mux := http.NewServeMux()
//! mux.HandleFunc("GET /users/{id}", getUser)
//! mux.Handle("POST /users", createUser)
//! http.HandleFunc("/legacy", legacyHandler) // matches every method
//!
//! r := chi.NewRouter()
//! r.Get("/runs/{id}", getRun)
//! r.Route("/items", func(r chi.Router) {
//!     r.Post("/", createItem)
//! })
//! r.Mount("/api", apiRouter())
//! ```
//!
//! The adapter is a deterministic, std-only lexical scanner over `.go` files
//! (sorted by repo-relative path). It masks comments and string/rune literals
//! with the shared Go lexer before any structural match, so a registration
//! inside a comment, an interpreted string or a raw string never becomes a
//! route. Gin is intentionally not handled: issue #118 scopes the adapter to
//! `net/http` and `chi`.
//!
//! ## Route discovery
//!
//! - **`net/http`:** `mux.HandleFunc(pattern, handler)` and
//!   `mux.Handle(pattern, handler)` on a `http.NewServeMux()` value, plus the
//!   package-level `http.HandleFunc` / `http.Handle` (DefaultServeMux).
//!   Go 1.22 patterns `"GET /users/{id}"`, `"POST /users"` and bare
//!   `"/users/{id}"` are parsed: the method prefix selects one operation, a
//!   method-less pattern is emitted as a single `GET` operation (ServeMux
//!   actually matches every method; one predictable operation per handler is
//!   deliberate, documented in `docs/adapters.mdx`). `{id...}` wildcards and
//!   `{$}` end-of-path markers are reported as
//!   `unsupported_path_template` exclusions, host patterns
//!   (`"example.com/x"`) as `unsupported_path`.
//! - **Constant patterns:** pattern and method arguments are folded through
//!   package-level `const`/`var` string bindings (`"GET "+startPath`,
//!   `RouteDeleteAccount`, `paths.Code`) with `+` concatenation, local
//!   bindings in scope, and constants of imported packages through their
//!   import alias. Folding is bounded and cycle-safe; an expression that
//!   cannot be folded is reported as a `dynamic_url` exclusion, never
//!   silently dropped.
//! - **`chi`:** `r.Get` / `Post` / `Put` / `Patch` / `Delete` / `Head` /
//!   `Options` (the seven standard methods Nasca models; `CONNECT` and
//!   `TRACE` registrations are skipped), `r.Handle(pattern, h)`,
//!   `r.HandleFunc(pattern, h)` and `r.Method("GET", path, h)`.
//!   `r.Route("/prefix", func(r chi.Router) { ... })` nests a prefix,
//!   `r.Group(func(r chi.Router) { ... })` inherits the parent prefix, and
//!   `r.Mount("/prefix", subRouter)` mounts another router.
//! - **Nested prefixes:** same-file closures shadow the outer router; mounts
//!   compose through package-level variables and statically returning router
//!   factories, including across files of one package and through static
//!   imports (`pkg.Router()`, `pkg.SubRouter`). A mount target that cannot be
//!   resolved statically fails closed: its routes are reported as
//!   `mounted_router_unresolved` exclusions (at the known prefix plus a
//!   `<mounted-router-unresolved>` segment) instead of being rooted.
//! - **Receiver validation:** a registration must be called on a router:
//!   a value created by `chi.NewRouter()`/`http.NewServeMux()`, mounted,
//!   carrying a prefix edge, or declared as a router type. A router held in
//!   a struct field (`s.mux.HandleFunc`) is resolved through the struct's
//!   declared field type (including embedded structs and named router
//!   aliases). `cache.Get("/k")` and `r.URL.Query().Get("q")` are not
//!   registrations; a selector that could be a router field but cannot be
//!   resolved is a `router_unresolved` exclusion.
//! - **Path templates:** `{id}` (Go 1.22 and chi), `:id` (gin spelling, not
//!   discovered but normalized if it appears), `{id...}` wildcards are
//!   classified by the shared normalizer (issue #99). Expressible forms stay
//!   as declared; wildcard/optional forms become exclusions.
//! - **Handler citations:** receiver- and binding-aware (issue #152): a
//!   method value (`s.publish`) resolves through the receiver's declared type
//!   to the matching method, never to a same-named method on another type;
//!   bare identifiers resolve as locals/parameters, tracing initializers
//!   through `http.HandlerFunc(h)`/middleware wrappers, call-site arguments,
//!   and multi-value factory returns. Imported selectors search only their
//!   package; inline closures fall back to the operation citation while
//!   their bodies are still analyzed for schema seeds, and unresolved
//!   handlers fall back with `schema_seed_unknown`.
//! - **Operation citations:** the smallest deterministic window (at most 16
//!   lines) around the registration that passes the Go operation anchor
//!   (method and path in the same registration). Registrations that cannot be
//!   anchored within the cap emit `operation_citation_exceeds_span_cap`.
//!
//! ## Handler facts
//!
//! The route task payload has no parameter field, so the adapter can only
//! carry what the payload models: `schema_seeds` (named Go types decoded from
//! the request body or encoded into the response), `nearby_schema_spans`, and
//! `schema_seed_unknown` when a decode/encode target's type cannot be
//! determined. Path parameters come from the path template itself (normalized
//! at assembly), while query parameters (`r.URL.Query().Get("x")`) and headers
//! (`r.Header.Get("X")`) are visible to the agent through the handler
//! citation; they are not drafted by the adapter.
//!
//! ## Shared schema discovery
//!
//! `type X struct { ... }` declarations become `deterministic_static` schemas:
//!
//! - `json:"name,omitempty"` sets the wire name and optionality; `json:"-"`
//!   skips a field; a missing tag keeps the Go field name. Multi-name field
//!   lines emit one property per name (a shared explicit tag is last-wins),
//!   unexported fields are skipped unless a `json` tag names them, and
//!   nested anonymous struct fields select only their own brace-depth-zero
//!   tag so inner tags (including `json:"-"`) never leak onto or drop the
//!   outer field (issue #151).
//! - Pointer fields are nullable and optional when tagged `omitempty`.
//! - Slices/arrays map to `array` with `item_type`, maps to `object`,
//!   `time.Time`/`uuid.UUID` to `string`, `[]byte` to `string`, and named
//!   struct references are kept as `type_name`/`type_refs`.
//! - Embedded structs are inlined when discovered in the same run (their own
//!   property spans win), cycles are cut, and embedded fields with a tag stay
//!   one referenced property.
//! - Schemas are deduplicated by name (sorted file order wins) and sorted by
//!   name. Reachable-only selection happens in App (issue #90).
//!
//! ## Test-code exclusion
//!
//! By default `*_test.go` files and `.go` files under `testdata/` directory
//! segments are skipped and reported as [`AdapterExclusion::test_code`]
//! entries; `DiscoverOptions { include_tests: true }` scans them normally.
//!
//! ## Status symbols and implicit-OK markers
//!
//! `status_symbols(code)` returns the `http.Status*` constant spellings
//! (`http.StatusNotFound`, ...). `implicit_ok_markers()` returns body markers
//! (`w.Write(`, `json.NewEncoder(`, `json.Marshal(`, ...) consulted only for an
//! implicit 200.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::{Citation, SchemaType, SourceKind, is_valid_route_path};
use crate::io::citation_reader::{
    AnchorLanguage, MAX_SPAN_LINE_DIFF, operation_anchor_matches_in, strip_comments_in,
};
use crate::io::go_lex::lex_go;

use super::{
    AdapterDiscovery, AdapterError, AdapterExclusion, AdapterProperty, AdapterRoute, AdapterSchema,
    DiscoverOptions, FrameworkAdapter, GlobPattern, path_template::normalize_path_template,
    route_key,
};

mod consts;
mod decls;
mod files;
mod handler_trace;
mod handlers;
mod lexer;
mod router_graph;
mod router_prefixes;
mod schemas;
mod syntax;

use consts::*;
use decls::*;
use files::*;
use handler_trace::*;
use handlers::*;
use lexer::*;
use router_graph::*;
use router_prefixes::*;
use schemas::*;
use syntax::*;

const REASON_DYNAMIC_URL: &str = "dynamic_url";
const REASON_UNSUPPORTED_PATH: &str = "unsupported_path";
const REASON_INVALID_URL: &str = "invalid_url";
const REASON_MISSING_PATH: &str = "missing_path";
const REASON_MOUNTED_ROUTER_UNRESOLVED: &str = "mounted_router_unresolved";
const REASON_ROUTER_UNRESOLVED: &str = "router_unresolved";
const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
const REASON_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported_path_template";
const REASON_UNSUPPORTED_METHOD: &str = "unsupported_method";

const DYNAMIC_PATH: &str = "/<dynamic-url>";
const UNSUPPORTED_PATH: &str = "/<unsupported-path>";
const INVALID_PATH: &str = "/<invalid-url>";
const UNRESOLVED_MOUNT_SEGMENT: &str = "/<mounted-router-unresolved>";

const MAX_DETECT_FILES: usize = 256;
const MAX_DETECT_DEPTH: usize = 8;
const MAX_DETECT_FILE_BYTES: u64 = 1_000_000;

/// Directory names skipped by both detection and discovery.
const SKIP_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "vendor",
    "__pycache__",
    ".venv",
    "dist",
    "build",
];

const IMPLICIT_OK_MARKERS: &[&str] = &[
    "w.Write(",
    "json.NewEncoder(",
    "json.Marshal(",
    "io.WriteString(w,",
    "fmt.Fprint(w,",
    "render.Render(",
    "render.JSON(",
    "render.Respond(",
    "render.RenderList(",
    "pprof.Handler(",
    "pprof.Index",
    "pprof.Profile",
    "pprof.Symbol",
    "pprof.Cmdline",
    "pprof.Trace",
    "expvar.Handler(",
];

/// Go (`net/http`, `chi`) discovery adapter.
#[derive(Debug, Default)]
pub struct GoAdapter;

impl FrameworkAdapter for GoAdapter {
    fn id(&self) -> &'static str {
        "go"
    }

    fn detect(&self, repo: &Path) -> bool {
        repo.is_dir() && detect_walk(repo)
    }

    fn discover_with_options(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
        options: DiscoverOptions,
    ) -> Result<AdapterDiscovery, AdapterError> {
        discover_repo(repo, includes, options)
    }

    fn status_symbols(&self, code: u16) -> &'static [&'static str] {
        go_status_symbols(code)
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        IMPLICIT_OK_MARKERS
    }
}

#[cfg(test)]
mod tests;
