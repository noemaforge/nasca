//! Express (JavaScript / TypeScript) adapter.
//!
//! # Scope
//!
//! Express applications declare routes with method calls on an application or
//! router object:
//!
//! ```js
//! const express = require('express');
//! const app = express();
//! const router = express.Router();
//!
//! router.get('/items/:id', getItem);
//! app.use('/api', router);
//! ```
//!
//! The adapter is a deterministic, std-only lexical scanner. It skips `//`
//! line comments, `/* ... */` block comments, `'...'`/`"..."` strings,
//! template literals (`` `...` `` with `${...}` expressions treated as opaque
//! nesting), and recognizable regex literals while preserving byte offsets for
//! exact citations.
//!
//! ## Route discovery
//!
//! - Method calls `.get`, `.post`, `.put`, `.patch`, `.delete`, `.head`, and
//!   `.options` on an in-file router variable (declared as `express()` or
//!   `express.Router()` / `Router()`). `.all(...)` is expanded to the seven
//!   standard methods in deterministic order.
//! - Chained `app.route('/x').get(h).post(h)` declarations are supported.
//! - Mounting via `app.use('/prefix', router)` (including nested mounts,
//!   `app.use(router)` with no prefix, and nested mounts composed across
//!   files) joins mount prefixes onto route paths. A router mounted at
//!   multiple prefixes yields one route per mount prefix.
//! - Cross-file mounts are resolved through static import/export bindings:
//!   `import { productRouter } from './products/product.routes'`,
//!   `const routes = require('./routes')`, `module.exports = router`,
//!   `export default router`, and router factories such as
//!   `export function productRouter(deps) { const router = express.Router();
//!   ...; return router; }`, `export const productRouter = () => { ... }`, or
//!   arrow factories returning a router. Relative specifiers resolve against
//!   the scanned files (a `.js` specifier may name a `.ts` file; directory
//!   imports try `index.*`). Dependency arguments are ignored: only the
//!   router the factory returns is mounted. Resolution is cycle-safe and
//!   depth-bounded.
//! - Unresolved mounts fail closed. A mount whose target cannot be resolved
//!   (missing module, dynamic prefix, computed factory, non-static export)
//!   emits a `mounted_router_unresolved` exclusion for its known prefix (for
//!   example `/products/<mounted-router-unresolved>`). A router that is
//!   exported (directly, or returned by an exported factory) with no resolved
//!   mount prefix is never emitted at the root: its local routes become
//!   `mounted_router_unresolved` exclusions at their local paths. Resolved
//!   mounts become part of the route path, so two routers that declare the
//!   same local path under different mounts stay distinct canonical route
//!   keys.
//! - Dropped mount prefixes are reported, never rooted: a composed prefix
//!   over 256 characters (`mount_prefix_too_long`), global budget exhaustion
//!   (`mount_prefix_budget_exhausted`), the 16-prefix-per-router cap
//!   (`mount_prefix_limit_exceeded`), and router cycles
//!   (`mounted_router_cycle`) each emit an exclusion at the known prefix.
//!   Expansion is path-aware, so a cycle stops at the repeated node instead
//!   of manufacturing phantom `/a/b/a/b/...` operations.
//! - Static paths are single/double-quoted strings or template literals with
//!   no `${...}` interpolation. Template literals with interpolation and
//!   computed path expressions emit `dynamic_url`; regex-literal paths emit
//!   `unsupported_path`. Invalid paths emit `invalid_url`. Optional segments
//!   (`:id?`) and wildcards (`*`, `*name`) cannot be expressed as an OpenAPI
//!   template and emit `unsupported_path_template`; regex parameters
//!   (`:id(\d+)`) normalize to `{id}` at assembly with the regex recorded in
//!   the route payload's `path_constraints`.
//! - Transport is always `http` (the adapter does not classify SSE or
//!   websocket upgrades; those can be registered or adjusted by the agent).
//! - Handler citations resolve same-file `function h`, `async function h`,
//!   and `const h = async (req, res) => ...` declarations. Inline or
//!   unresolved handlers fall back to the operation citation.
//!
//! ## Shared schema discovery
//!
//! TypeScript `interface X { ... }` and `type X = { ... }` declarations are
//! discovered as `deterministic_static` schemas with per-property metadata
//! (`string`, `number`, `boolean`, `array`, `object`, `null`; optional `?`
//! and `| undefined` / `| null` mark properties not required; named types are
//! retained as `type_name`/`type_refs`; interface `extends` chains are
//! merged). Named non-object aliases are resolved first, so a property typed
//! by a union alias (`type OrderStatus = "placed" | "cancelled"`) maps to its
//! underlying primitive (`string`) instead of an opaque object with a
//! dangling `type_name`; a union whose members share a primitive keeps that
//! primitive. Handler annotations `Request<Params, ResBody, ReqBody, Query>`
//! and `Response<Body>` seed the named schemas they reference. Handler bodies
//! are also typed: parameter and local annotations, `as` assertions
//! (`req.body as CreateOrder`), and the declared return types of called
//! functions and class methods (resolved through relative imports) seed the
//! schemas they carry. A handler whose response values cannot be typed sets
//! `schema_seed_unknown` so reachable-only schema selection fails open; a
//! handler whose response is a literal or otherwise fully analyzed is known
//! with no seeds. JSDoc `@typedef` and runtime validators such as zod are not
//! interpreted (documented limitation).
//!
//! ## Test-code exclusion
//!
//! By default files under `tests/`, `test/`, or `__tests__/` directory
//! segments and `*.test.*` / `*.spec.*` files are skipped and reported as
//! [`AdapterExclusion::test_code`] entries (counted in the discovery exclusion
//! total and its per-reason breakdown, but creating no task rows);
//! `DiscoverOptions { include_tests: true }` scans them normally. Hidden
//! names and build/dependency directories (`node_modules`, `vendor`, `dist`,
//! `build`, `coverage`, `target`, `__pycache__`, `.venv`) are skipped by both
//! detection and discovery.
//!
//! ## Status symbols & implicit-OK markers
//!
//! `status_symbols(code)` returns an empty slice: Express statuses are numeric
//! (`res.status(404)`), and the citation gate already anchors numeric literals.
//! `implicit_ok_markers()` returns `res.json(`, `res.send(`,
//! `res.status(200)`, `res.end(`, and `res.sendStatus(200)`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::{Citation, SchemaType, SourceKind, is_valid_route_path};
use crate::io::citation_reader::{
    AnchorLanguage, MAX_SPAN_LINE_DIFF, operation_anchor_matches_in, strip_comments_in,
};
use crate::io::js_lex::JsLexTracker;

use super::{
    AdapterDiscovery, AdapterError, AdapterExclusion, AdapterProperty, AdapterRoute, AdapterSchema,
    DiscoverOptions, FrameworkAdapter, GlobPattern, path_template::normalize_path_template,
    route_key,
};

const REASON_DYNAMIC_URL: &str = "dynamic_url";
const REASON_UNSUPPORTED_PATH: &str = "unsupported_path";
const REASON_INVALID_URL: &str = "invalid_url";
const REASON_MISSING_PATH: &str = "missing_path";
const REASON_MOUNTED_ROUTER_UNRESOLVED: &str = "mounted_router_unresolved";
const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
/// Route path uses a framework form OpenAPI cannot express faithfully
/// (optional segment, wildcard); reported instead of inventing a path.
const REASON_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported_path_template";

const DYNAMIC_PATH: &str = "/<dynamic-url>";
const UNSUPPORTED_PATH: &str = "/<unsupported-path>";
const INVALID_PATH: &str = "/<invalid-url>";
const UNRESOLVED_MOUNT_SEGMENT: &str = "/<mounted-router-unresolved>";

const METHOD_ORDER: [Method; 7] = [
    Method::Get,
    Method::Post,
    Method::Put,
    Method::Patch,
    Method::Delete,
    Method::Head,
    Method::Options,
];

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
    "coverage",
    "__mocks__",
];

const IMPLICIT_OK_MARKERS: &[&str] = &[
    "res.json(",
    "res.send(",
    "res.status(200)",
    "res.end(",
    "res.sendStatus(200)",
];

/// Express (JavaScript / TypeScript) adapter.
#[derive(Debug, Default)]
pub struct ExpressAdapter;

impl FrameworkAdapter for ExpressAdapter {
    fn id(&self) -> &'static str {
        "express"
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

    fn status_symbols(&self, _code: u16) -> &'static [&'static str] {
        &[]
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        IMPLICIT_OK_MARKERS
    }
}

mod calls;
mod decls;
mod detect;
mod discover;
mod handlers;
mod lexer;
mod modules;
mod mounts;
mod resolver;
mod seeds;
mod ts_schemas;
mod ts_types;
mod type_expr;
mod type_index;
mod type_infer;
mod type_scan;

use calls::*;
use decls::*;
use detect::*;
use discover::*;
use handlers::*;
use lexer::*;
use modules::*;
use mounts::*;
use resolver::*;
use seeds::*;
use ts_schemas::*;
use ts_types::*;
use type_expr::*;
use type_index::*;
use type_scan::*;

#[cfg(test)]
mod tests;
