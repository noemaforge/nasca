//! Rust `axum` + `serde` adapter (primary target: Kindread).
//!
//! T3.6 owns route and transport discovery: a balanced-token scanner for
//! `.route(...)`, `.fallback(...)`, `.fallback_service(...)`, `.route_service(...)`
//! and `.merge(...)` plus transport classification from handler definitions
//! (`Sse<...>` / `text/event-stream` -> `sse`, `WebSocketUpgrade` / `WebSocket`
//! / `extract::ws` -> `websocket`, fallback -> `static_fallback`).
//!
//! T3.7 owns Phase 1.5 shared schema discovery and the status/OK anchor
//! tables. Serde structs and enums are found from `#[derive(...)]` attributes
//! that include `Serialize` or `Deserialize`; `#[serde(...)]` container and
//! field attributes (`rename`, `rename_all`, `rename_all_fields`, `default`,
//! `skip`, `skip_serializing_if`, `flatten`, `tag`, `content`, `untagged`) are
//! honored. `AdapterSchema` carries declaration plus per-property spans and
//! typed [`AdapterProperty`] metadata, both keyed by the effective wire name.
//! Each property metadata entry keeps the Rust declaration identifier
//! (`rust_name`), effective wire/OpenAPI name (`wire_name`), mapped
//! `schema_type`, `required`, optional array `item_type`, and optional
//! referenced `type_name`; each span is the exact field declaration window.
//!
//! # Serde to `SchemaType` mapping
//!
//! | Rust type | `SchemaType` |
//! | --- | --- |
//! | `String`, `&str`, `char`, `Cow<_, str>`, `Uuid`, `PathBuf`, date/time types | `string` |
//! | `u8`..`u128`, `usize`, `i8`..`i128`, `isize` | `integer` |
//! | `f32`, `f64` | `number` |
//! | `bool` | `boolean` |
//! | `Vec<T>`, `[T]`, `[T; N]`, sets, tuples | `array` (every tuple element type is retained internally; the contract records the first) |
//! | `HashMap<K, V>`, `BTreeMap<K, V>`, `serde_json::Value`, `serde_json::Map` | `object` |
//! | `std::time::Duration` | `object` (`serde` emits `{ "secs": u64, "nanos": u32 }`) |
//! | `()` and `PhantomData<T>` | `null` |
//! | `Option<T>` | `T` with `optional = true` and `required = false` |
//! | any other named type | `object` with the type name recorded as a `$ref`-like target |
//!
//! Tuple structs and `#[serde(transparent)]` structs project their single
//! inner type transparently: a named serde type expands into that schema's
//! properties, while a scalar contributes no synthetic `0` object property.
//! Multi-field tuple structs are arrays and keep one property per element.
//!
//! `required` is true only when a field is not `Option`, has no
//! `#[serde(default)]` (field or container), and has no `skip_serializing_if`
//! / directional skip: a property that can be omitted from either direction of
//! the wire representation is treated as optional because one shared schema
//! serves both requests and responses. Directional serde forms
//! (`rename(serialize = "...", deserialize = "...")`, likewise
//! `rename_all` / `rename_all_fields`) deterministically pick the
//! `serialize` spelling (the name the server emits), falling back to
//! `deserialize`.
//!
//! `#[serde(flatten)]` is resolved in a second pass over all scanned files:
//! when the flattened type is a serde schema discovered in the same run, its
//! properties are inlined with their own exact citations (transitively, with
//! cycles cut). External shapes (`serde_json::Value`, `HashMap`, types from
//! other crates) have no discoverable named fields and therefore contribute no
//! property; this is a documented limitation of static discovery.
//!
//! Macro invocation token trees (`quote! { ... }`, `json!(...)`, ...) are
//! skipped like `macro_rules!` templates so they cannot produce phantom
//! schemas. A documented allowlist of item-defining macros (`cfg_if`,
//! `pin_project`, `pin_project_lite`, `paste`, `bitflags`) is transparent
//! instead: their brace bodies are scanned for real items.
//!
//! An externally tagged enum (serde's default) with only unit variants is a
//! string, and its variants are recorded as the allowed values
//! ([`AdapterEnumValue`]). Other enums are projected into the property map
//! because the schema contract has no `oneOf`; this is a documented limitation
//! of the flat property model:
//!
//! - Externally tagged enums with a payload keep one property per variant
//!   keyed by wire name: unit variants as `string`, newtype variants with the
//!   inner mapping, tuple variants as `array`, struct variants as `object`.
//!   That is exact for payload variants (`{ "Variant": payload }`).
//! - `#[serde(tag = "...")]` (internally tagged) enums expose the tag as a
//!   required string. Struct-variant fields and newtype payloads that resolve
//!   to a discovered struct are inlined as *optional* properties: a field only
//!   applies while its tag is selected, so the flat map never claims it is
//!   always present.
//! - `#[serde(tag = "...", content = "...")]` (adjacently tagged) enums expose
//!   the tag (required string) and content (optional object) properties. The
//!   content shape depends on the tag; its referenced types are unioned.
//! - `#[serde(untagged)]` enums fall back to the Rust variant name as a
//!   payload-shape inventory because there is no wire discriminator.
//!
//! A flat property map cannot state that a field is impossible under another
//! tag, so every tagged union is over-approximated: all variant fields are
//! allowed and none is required. A faithful representation needs a
//! `oneOf`/`discriminator` element in the schema contract.
//!
//! Unsupported or unanchorable forms are reported as [`AdapterExclusion`]s
//! rather than silently dropped: `.route_service(...)` (`route_service`),
//! method-router expressions or `let`-bound variables that are not inline
//! method calls (`unresolved_method_router` / `method_router_variable`),
//! wildcard/catch-all paths such as `*rest` or `{*rest}`
//! (`unsupported_path_template`, issue #99), and
//! route declarations whose complete `.route(...)` span exceeds the 16-line
//! citation cap (`operation_citation_exceeds_span_cap`). The last case is
//! fail-closed because a truncated declaration cannot pass the operation anchor
//! gate. Kindread's NDJSON replay stream (`application/x-ndjson`) therefore
//! remains `http`; its server surface yields 21 operations plus the fallback,
//! and MCP router files are scanned independently.
//!
//! Route path arguments are constant-folded (issue #155): a string literal,
//! a `const`/`static` binding, enclosing parentheses, and `concat!(...)` of
//! literals. An unqualified constant resolves lexically in the route's own
//! file (the innermost block containing the reference wins, so a binding in a
//! nested module or another function never shadows an outer one), then a
//! binding in another file; a qualified one (`crate::api::PATH`,
//! `super::auth::PATH`) maps to that module's file first. Otherwise
//! equal-valued bindings anywhere in the scanned tree resolve, and ambiguity
//! or any candidate that cannot fold fails closed. A path expression that
//! cannot be folded is reported as a `dynamic_url` exclusion at
//! `/<dynamic-url>`, and one that folds to an invalid path as `invalid_url` at
//! `/<invalid-url>`, instead of being dropped. A path expression the anchor
//! gate's comment stripper would truncate (a hashed raw string or a raw
//! identifier, anywhere in the expression) is reported as
//! `operation_anchor_unavailable` rather than emitted as a route that can
//! never anchor. The operation anchor accepts constant path operands: a
//! constant declared in the citation span is compared exactly, an out-of-span
//! one is opaque but must stay consistent with the literal chunks, so a
//! folded registration is not doomed at submission. `any(...)`/all-method
//! registrations have no `Method` variant in this contract; they stay a
//! single `GET` `unresolved_method_router` exclusion rather than being
//! expanded into seven operations.
//!
//! # Test-code exclusion
//!
//! By default (issue #86) files under any `tests/`, `benches/`, or `examples/`
//! directory segment are skipped, and `#[cfg(test)]` / `#![cfg(test)]` /
//! `#[cfg(all(test, ...))]` items (including `mod tests { ... }` blocks) are
//! masked out lexically before route, function, and serde schema scanning
//! while preserving offsets and line numbers for citations. Each skipped
//! source is reported as an [`AdapterExclusion::test_code`] entry rather than
//! silently dropped. `DiscoverOptions { include_tests: true }` (CLI
//! `--include-tests`, MCP `include_tests`) disables both filters.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, Transport};
use crate::core::fragment::{Citation, EnumValue, SchemaType, SourceKind, is_valid_route_path};
use crate::io::citation_reader::{MAX_SPAN_LINE_DIFF, operation_anchor_matches, strip_comments};

use super::{
    AdapterDiscovery, AdapterEnumValue, AdapterError, AdapterExclusion, AdapterProperty,
    AdapterRoute, AdapterSchema, DiscoverOptions, FrameworkAdapter, GlobPattern,
    path_template::normalize_path_template, route_key,
};

mod cfg_test;
mod const_eval;
mod const_index;
mod files;
mod lexer;
mod response_analysis;
mod routes;
mod schema_items;
mod schema_types;
mod seeds;
mod serde_attrs;

use cfg_test::*;
use const_eval::*;
use const_index::*;
use files::*;
use lexer::*;
use response_analysis::*;
use routes::*;
use schema_items::*;
use schema_types::*;
use seeds::*;
use serde_attrs::*;

/// Canonical catch-all path used for `.fallback(...)` / `.fallback_service(...)`
/// routes. The registry validates adapter paths as starting with `/` and free
/// of whitespace.
const FALLBACK_PATH: &str = "/*";
const REASON_ROUTE_SERVICE: &str = "route_service";
const REASON_UNRESOLVED_METHOD_ROUTER: &str = "unresolved_method_router";
const REASON_METHOD_ROUTER_VARIABLE: &str = "method_router_variable";
const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
const REASON_OPERATION_ANCHOR_UNAVAILABLE: &str = "operation_anchor_unavailable";
const REASON_DYNAMIC_URL: &str = "dynamic_url";
const REASON_INVALID_URL: &str = "invalid_url";
/// Route path expression that cannot be folded statically; reported instead
/// of dropping the registration.
const DYNAMIC_PATH: &str = "/<dynamic-url>";
/// Route path that folded to a statically known but invalid path; reported
/// instead of dropping the registration.
const INVALID_PATH: &str = "/<invalid-url>";
/// Route path uses a framework form OpenAPI cannot express faithfully
/// (wildcard/catch-all); reported instead of inventing a path.
const REASON_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported_path_template";

/// Bounds for cheap `detect` repository probing.
const MAX_DETECT_FILES: usize = 256;
const MAX_DETECT_DEPTH: usize = 8;
const MAX_DETECT_FILE_BYTES: u64 = 1_000_000;

/// Rust `axum` + `serde` adapter: deterministic route, transport, and shared
/// schema discovery over `axum` routers and serde types.
#[derive(Debug, Default)]
pub struct RustAxumAdapter;

impl FrameworkAdapter for RustAxumAdapter {
    fn id(&self) -> &'static str {
        "rust-axum"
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
        status_symbols_for(code)
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        IMPLICIT_OK_MARKERS
    }
}

#[cfg(test)]
mod tests;
