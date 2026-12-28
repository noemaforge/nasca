//! FastAPI adapter for Python API applications.
//!
//! # Scope
//!
//! Scans `--include`-scoped `.py` files for FastAPI route declarations and
//! Pydantic models. The scanner is token-aware: comments and string contents
//! are masked before any structural match, so a decorator inside a docstring or
//! a comment never becomes a route.
//!
//! - **Route decorators:** `@app.get(...)`, `@router.post(...)`,
//!   `@api_v1.delete(...)`, ... for the seven standard HTTP methods, plus
//!   `@router.api_route(path, methods=["GET", "POST"])` when the methods list is
//!   a static list of string literals. `@app.websocket(...)` is reported as an
//!   exclusion: a websocket endpoint is not an HTTP operation and OpenAPI
//!   cannot express it. A path spelled as an f-string resolves when every
//!   interpolation is static (`f"{API_PREFIX}/health"` with `API_PREFIX =
//!   "/api/v1"`); doubled braces unescape to a path parameter
//!   (`f"{API_PREFIX}/projects/{{project_id}}"` -> `/api/v1/projects/{project_id}`).
//! - **Path prefixes:** `APIRouter(prefix="/x")` and
//!   `include_router(router, prefix="/y")` compose transitively across nested
//!   routers (`/x/y/...` from the route outward). Prefixes follow the FastAPI
//!   order: route path, own router prefix, include prefix, parent router
//!   prefix, ..., app. Include and router declarations resolve across files
//!   through static `import` / `from ... import ...` bindings, and a binding
//!   assigned from a factory (`app = create_app()`) follows the factory's
//!   static `return` statements to the router it returns.
//! - **Static prefixes:** a prefix expression that is a string literal, `None`,
//!   an f-string whose interpolations are all static, or a dotted name bound to
//!   exactly one string literal in the scanned tree (a module constant or a
//!   settings/class attribute such as `settings.API_V1_STR = "/api/v1"`)
//!   resolves to that literal. Anything else is a dynamic prefix and fails
//!   closed as an exclusion.
//! - **Handler citations:** the `def` / `async def` declaration through the end
//!   of its signature colon.
//! - **Operation citations:** the widest window around the route decorator
//!   and handler that fits the 16-line cap and passes the Python operation
//!   anchor, narrowed only when the anchor rejects it. Decorators mounted
//!   under a router prefix anchor on the decorator path as a suffix of the
//!   emitted path.
//!
//! # Parameters, bodies and responses
//!
//! Handler signatures are parsed for `Query` / `Path` / `Header` / `Cookie` /
//! `Body` / `Form` / `File` parameters, defaults and requiredness, `Depends`
//! dependencies, Pydantic body models, `response_model=...`, `responses={...}`
//! models and return annotations. The route task payload has no parameter
//! field the adapter could fill, so these facts feed the outputs it *can*
//! carry:
//!
//! - `schema_seeds` (and the reachability closure, issue #90) from every model
//!   referenced by a body parameter, `response_model`, `responses` models, a
//!   query-model parameter, or the return annotation; `schema_seed_unknown` is
//!   set when the handler carries no annotation at all.
//! - `nearby_schema_spans` for every discovered Pydantic model referenced by
//!   the handler, so a drafter can `$ref` them from the claim.
//! - `security` ([`SecurityHint`]): `requires_auth` when a `Depends(...)` /
//!   `Security(...)` / decorator dependency looks like an auth guard
//!   (`HTTPBearer`, `OAuth2PasswordBearer`, `get_current_user`, ...), including
//!   router- and app-level dependencies. Every `Security(...)` dependency
//!   counts, as does any dependency name containing an auth-ish fragment
//!   (`auth`, `token`, `require`, `parent`, `current_user`, `get_current`,
//!   `login`, `permission`); plain data dependencies such as `get_db` do not.
//! - `path_constraints` from a `Path(..., pattern="...")` path parameter.
//!
//! `status_code=`, `responses=` statuses and `HTTPException` statuses are not
//! stored on the route claim: the claim's source spans already contain them and
//! the agent drafts the responses, with `status_symbols` providing the
//! `status.HTTP_...` anchor spellings.
//!
//! # Pydantic schemas (Phase 1.5)
//!
//! `class X(BaseModel):` (and `SQLModel`, which is Pydantic underneath) becomes
//! one shared schema. Each field exposes [`AdapterProperty`] metadata keyed by
//! wire name: `rust_name` is the declaration name, `wire_name` is the
//! `Field(alias=...)` alias when present, `schema_type` comes from the
//! annotation, `required` is false for an `Optional` annotation or any default,
//! `nullable` is true for `Optional[T]` / `T | None`, `item_type` for arrays,
//! and `type_name`/`type_refs` for nested models. The members of an `Enum`,
//! `StrEnum` or `IntEnum` class are recorded as its allowed values
//! ([`AdapterEnumValue`]), provided that every one of them can be read.
//!
//! Not interpreted: `Config`/`model_config` `alias_generator`, validators,
//! computed fields, discriminated unions and Pydantic generic specialization.
//! Such a field keeps its declaration name and mapped annotation type.
//!
//! # Exclusions
//!
//! Route exclusions use stable reasons: `dynamic_url` (computed decorator
//! path that could not be resolved), `invalid_url`, `unsupported_path_template`
//! (wildcards/optional segments), `router_unresolved` (decorator owner cannot
//! be resolved), `router_prefix_unresolved` (dynamic prefix or unresolved
//! include chain; the known prefix is kept with a `<router-prefix-unresolved>`
//! segment), `hidden_from_schema` (`include_in_schema=False` on the route,
//! its router, or an `include_router` along the mount path), and
//! `operation_citation_exceeds_span_cap` /
//! `operation_anchor_unavailable` / `handler_citation_exceeds_span_cap` for
//! citation failures. `websocket_route` marks a websocket decorator.
//!
//! # App metadata
//!
//! `FastAPI(title=..., version=...)` (dotted, annotated, or via a variable)
//! seeds the assembled OpenAPI `info.title` / `info.version`. Values resolve
//! through the tree-wide constant index (a literal, a uniquely bound dotted
//! constant such as `__version__` or `settings.TITLE`, or a static f-string);
//! dynamic, blank, or ambiguous values are dropped and disagreeing
//! declarations cancel. Seeds are carried on [`AdapterDiscovery::title`] /
//! [`AdapterDiscovery::version`] and only fill empty workspace metadata at
//! the App layer, so `assemble --title` / `--api-version` always win.
//!
//! By default (issue #86) `.py` files under any `tests/` directory segment and
//! files named `test_*.py`, `*_test.py`, or `conftest.py` are skipped and
//! reported as [`AdapterExclusion::test_code`] entries; `DiscoverOptions
//! { include_tests: true }` scans them normally.
//!
//! # Implementation notes
//!
//! The scanner is std-only: no Python parser dependency. Its masking, literal,
//! and annotation helpers mirror `python_ha.rs` (each adapter keeps its own
//! copy so they stay self-contained), with the schema mapping extended for
//! Pydantic field metadata.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::{Citation, EnumValue, SchemaType, SourceKind, is_valid_route_path};
use crate::core::value_source::python_text;
use crate::io::citation_reader::{AnchorLanguage, MAX_SPAN_LINE_DIFF, operation_anchor_matches_in};

use super::{
    AdapterDiscovery, AdapterEnumValue, AdapterError, AdapterExclusion, AdapterProperty,
    AdapterRoute, AdapterSchema, DiscoverOptions, FrameworkAdapter, GlobPattern, SecurityHint,
    path_template::normalize_path_template, route_key,
};

// ---------------------------------------------------------------------------
// Stable reasons and sentinels
// ---------------------------------------------------------------------------

const REASON_DYNAMIC_URL: &str = "dynamic_url";
const REASON_INVALID_URL: &str = "invalid_url";
const REASON_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported_path_template";
const REASON_ROUTER_UNRESOLVED: &str = "router_unresolved";
const REASON_ROUTER_PREFIX_UNRESOLVED: &str = "router_prefix_unresolved";
const REASON_WEBSOCKET_ROUTE: &str = "websocket_route";
const REASON_DYNAMIC_METHODS: &str = "dynamic_methods";
const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
const REASON_OPERATION_ANCHOR: &str = "operation_anchor_unavailable";
const REASON_HANDLER_SPAN_CAP: &str = "handler_citation_exceeds_span_cap";
const REASON_HIDDEN_FROM_SCHEMA: &str = "hidden_from_schema";

/// Wildcard exclusion path used when nothing better is known.
const UNKNOWN_PATH: &str = "/*";
/// Sentinel exclusion path for computed decorator paths.
///
/// The hyphen keeps it a non-simple-identifier segment, so
/// [`super::canonical_route_path`] leaves it literal instead of collapsing it
/// to `{}` (it cannot collide with a real `/{id}` route).
const DYNAMIC_PATH: &str = "/<dynamic-url>";
/// Sentinel segment for a router chain whose prefix cannot be resolved.
const UNRESOLVED_PREFIX_SEGMENT: &str = "/<router-prefix-unresolved>";
/// Sentinel segment for a decorator owner that cannot be resolved at all.
const UNRESOLVED_ROUTER_PATH: &str = "/<router-unresolved>";

/// HTTP methods in deterministic report order.
const METHOD_ORDER: [Method; 7] = [
    Method::Get,
    Method::Post,
    Method::Put,
    Method::Patch,
    Method::Delete,
    Method::Head,
    Method::Options,
];

/// Sort method lists into deterministic report order.
fn order_methods(methods: &mut [Method]) {
    methods.sort_by_key(|method| {
        METHOD_ORDER
            .iter()
            .position(|candidate| candidate == method)
            .unwrap_or(METHOD_ORDER.len())
    });
}

/// Bounds for cheap `detect` repository probing.
const MAX_DETECT_FILES: usize = 256;
const MAX_DETECT_DEPTH: usize = 8;
const MAX_DETECT_FILE_BYTES: u64 = 1_000_000;

/// Directory names skipped by detection and discovery.
const SKIP_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "vendor",
    "__pycache__",
    ".venv",
    "venv",
    ".tox",
    ".mypy_cache",
    ".pytest_cache",
    "dist",
    "build",
    "site-packages",
];

/// Python's tab stop for indentation columns.
const TAB_WIDTH: usize = 8;

/// Bounds for router prefix propagation.
const MAX_ROUTER_RESOLVE_DEPTH: usize = 8;
const MAX_MOUNT_DEPTH: usize = 32;
const MAX_MOUNTS_PER_ROUTER: usize = 16;
const MAX_PREFIX_BYTES: usize = 512;
const MAX_PROPAGATION_VISITS: usize = 4096;

// ---------------------------------------------------------------------------
// Adapter
// ---------------------------------------------------------------------------

/// FastAPI adapter.
#[derive(Debug, Default)]
pub struct FastApiAdapter;

impl FrameworkAdapter for FastApiAdapter {
    fn id(&self) -> &'static str {
        "fastapi"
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

/// Implicit-200 return-expression markers for FastAPI handlers.
///
/// The bare `return ` marker is Python-only evidence (see
/// [`crate::io::citation_reader::implicit_ok_marker_applies`]): a plain
/// `return x` is FastAPI's default 200 success response, while `return`
/// statements in Rust or JavaScript handlers are unrelated.
const IMPLICIT_OK_MARKERS: &[&str] = &[
    "JSONResponse(",
    "ORJSONResponse(",
    "PlainTextResponse(",
    "Response(",
    "return {",
    "return [",
    "return ",
];

/// Starlette/FastAPI `status` module spellings accepted for `code`.
fn status_symbols_for(code: u16) -> &'static [&'static str] {
    match code {
        200 => &["status.HTTP_200_OK"],
        201 => &["status.HTTP_201_CREATED"],
        202 => &["status.HTTP_202_ACCEPTED"],
        204 => &["status.HTTP_204_NO_CONTENT"],
        400 => &["status.HTTP_400_BAD_REQUEST"],
        401 => &["status.HTTP_401_UNAUTHORIZED"],
        403 => &["status.HTTP_403_FORBIDDEN"],
        404 => &["status.HTTP_404_NOT_FOUND"],
        405 => &["status.HTTP_405_METHOD_NOT_ALLOWED"],
        409 => &["status.HTTP_409_CONFLICT"],
        422 => &["status.HTTP_422_UNPROCESSABLE_ENTITY"],
        429 => &["status.HTTP_429_TOO_MANY_REQUESTS"],
        500 => &["status.HTTP_500_INTERNAL_SERVER_ERROR"],
        502 => &["status.HTTP_502_BAD_GATEWAY"],
        503 => &["status.HTTP_503_SERVICE_UNAVAILABLE"],
        504 => &["status.HTTP_504_GATEWAY_TIMEOUT"],
        _ => &[],
    }
}

mod annotations;
mod decorators;
mod detect;
mod discover;
mod lexer;
mod mounts;
mod parse;
mod resolve;
mod routers;
mod schemas;

use annotations::*;
use decorators::*;
use detect::*;
use discover::*;
use lexer::*;
use mounts::*;
use parse::*;
use resolve::*;
use routers::*;
use schemas::*;

#[cfg(test)]
mod tests;
