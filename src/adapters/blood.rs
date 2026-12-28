//! Blood (`pkg/http` `RouterBuilder`, `@derive(http.Api)`, `@derive(std.Json)`)
//! discovery adapter.
//!
//! # Scope
//!
//! Blood HTTP services declare routes in two ways:
//!
//! - **Imperative `http.RouterBuilder`:**
//!   ```blood
//!   fn routes(mut b: http.RouterBuilder) fails { http.RouteConflict } {
//!       let disk = http.BodyPlan.Worker {}
//!       b.add_with_plan(.Post, "/jobs", Route.Create.index().to_u32(), disk)?
//!       b.add(.Get, "/jobs/{id}", Route.Show.index().to_u32())?
//!   }
//!   ```
//! - **Declarative `@derive(http.Api)` services:**
//!   ```blood
//!   @derive(http.Api)
//!   pub service GateApi {
//!       @http.get(path: "/healthz")
//!       fn healthz() -> http.Response
//!
//!       @http.post(path: "/jobs", status: 202)
//!       @http.request(req)
//!       fn create(req: http.Request) -> http.Response
//!   }
//!   ```
//!
//! Shared schemas are structs annotated with `@derive(... std.Json ...)`,
//! respecting field-level `@std.Json(rename: ..., name: ..., omit_empty, skip,
//! raw: true)` attributes.
//!
//! # Lexical masking
//!
//! Every `.blood` file is masked with the formally modeled Blood scanner
//! ([`crate::core::lexical::scan_text`] with [`Family::Blood`]) and
//! [`crate::core::lexical::string_spans`] before any structural scan, so
//! comments, multiline strings, and raw strings never produce phantom routes or
//! schemas.
//!
//! # Status symbols and implicit-OK markers
//!
//! Both [`FrameworkAdapter::status_symbols`] and
//! [`FrameworkAdapter::implicit_ok_markers`] return empty slices on purpose.
//! [`crate::io::citation_reader`] already checks Blood's fixed-status
//! `pkg/http` constructors (`http.Response.ok`, `http.ResponseHead.ok`,
//! `http.With.created`, ...) with full qualification, call-parenthesis, and
//! `with_status` override checks; exposing bare strings here would bypass
//! those guards.
//!
//! # Test-code exclusion
//!
//! By default `*_tests.blood`, `*_test.blood`, and `.blood` files under
//! `tests/` or `testdata/` directory segments are excluded as
//! [`AdapterExclusion::test_code`]. `DiscoverOptions { include_tests: true }`
//! includes them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::{Citation, SchemaType, SourceKind, is_valid_route_path};
use crate::core::lexical::{self, Family};
use crate::io::citation_reader::{
    AnchorLanguage, MAX_SPAN_LINE_DIFF, operation_anchor_matches_in, strip_comments_in,
};

use super::{
    AdapterDiscovery, AdapterError, AdapterExclusion, AdapterProperty, AdapterRoute, AdapterSchema,
    DiscoverOptions, FrameworkAdapter, GlobPattern, path_template::normalize_path_template,
    route_key,
};

mod analysis;
mod files;
mod handlers;
mod lexer;
mod routes;
mod schemas;

use analysis::*;
use files::*;
use handlers::*;
use lexer::*;
use routes::*;
use schemas::*;

const REASON_DYNAMIC_URL: &str = "dynamic_url";
const REASON_INVALID_URL: &str = "invalid_url";
const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
const REASON_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported_path_template";

const DYNAMIC_PATH: &str = "/<dynamic-url>";
const INVALID_PATH: &str = "/<invalid-url>";

const MAX_DETECT_FILES: usize = 256;
const MAX_DETECT_DEPTH: usize = 8;
const MAX_DETECT_FILE_BYTES: u64 = 1_000_000;
const MAX_CONST_FOLD_DEPTH: usize = 16;

/// Directory names skipped by both detection and discovery.
const SKIP_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "vendor",
    "scratch",
    "dist",
    "build",
    "__pycache__",
    ".venv",
];

/// Blood (`pkg/http` `RouterBuilder`, `@derive(http.Api)`, `@derive(std.Json)`)
/// discovery adapter.
#[derive(Debug, Default)]
pub struct BloodAdapter;

impl FrameworkAdapter for BloodAdapter {
    fn id(&self) -> &'static str {
        "blood"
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
        // Handled strictly by `blood_response_has_status` in `citation_reader`.
        &[]
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        // Handled strictly by `blood_response_has_status` in `citation_reader`.
        &[]
    }
}

#[cfg(test)]
mod tests;
