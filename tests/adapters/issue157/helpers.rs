//! Regression tests for issue #157 (Express adapter), found by full-source
//! ingest of demo-shop-api:
//!
//! 1. a named string-literal union (`type OrderStatus = "placed" |
//!    "cancelled"`, used as `status: OrderStatus`) was reported as an opaque
//!    `object` property with a dangling `type_name`;
//! 2. inline Express handlers resolved no schema seeds, so every route was an
//!    unknown-seed route and reachable-only selection fell back to keeping
//!    every schema;
//! 3. `discover` reported `exclusions: 0` next to
//!    `exclusions_by_reason: {test_code: 4}`.
//!
//! These tests pin the fixed contract: unions map to their primitive without a
//! dangling reference, handlers seed schemas through `req.body` assertions and
//! imported class method return types, and the exclusion total agrees with its
//! per-reason breakdown (test-code skips count, while still creating no task
//! rows).

use std::path::Path;
use std::process::{Command, Output};

use nasca::adapters::{AdapterDiscovery, ExpressAdapter, FrameworkAdapter};
use nasca::core::discovery::Method;
use serde_json::Value;

pub(super) use crate::harness::{BIN, git_ceiling, write_repo};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub(super) fn discover(repo: &Path) -> AdapterDiscovery {
    ExpressAdapter
        .discover(repo, &[])
        .expect("discover Express fixture")
}

pub(super) fn find_route<'a>(
    discovery: &'a AdapterDiscovery,
    method: Method,
    path: &str,
) -> &'a nasca::adapters::AdapterRoute {
    discovery
        .routes
        .iter()
        .find(|route| route.method == method && route.path == path)
        .unwrap_or_else(|| {
            let found: Vec<String> = discovery
                .routes
                .iter()
                .map(|route| format!("{} {}", route.method.as_str(), route.path))
                .collect();
            panic!("missing route {} {path}; found {found:?}", method.as_str())
        })
}

pub(super) fn nasca_json(args: &[&str]) -> Value {
    let output: Output = Command::new(BIN)
        .args(args)
        .env("GIT_CEILING_DIRECTORIES", git_ceiling())
        .output()
        .expect("spawn nasca");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "nasca {args:?} stdout is not JSON ({err}): stdout {}, stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}
