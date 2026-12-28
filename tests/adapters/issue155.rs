//! Regression tests for issue #155: `rust-axum` silently missed routes whose
//! path argument is a constant.
//!
//! Found by full-source ingest of keystone: `src/mcp/http.rs:408-411` registers
//! `Router::new().route(ROUTE, any(handle))` and `.route(MCP_PATH, ...)` with
//! `ROUTE`/`MCP_PATH` declared as `const ...: &str` in the same or another
//! module. Neither route nor exclusion reached the contract.

use crate::harness::write_repo;
use std::path::{Path, PathBuf};

use nasca::adapters::{AdapterDiscovery, AdapterRoute, FrameworkAdapter, RustAxumAdapter};
use nasca::core::discovery::Method;
use nasca::core::evidence::ElementKind;
use nasca::core::fragment::SourceKind;
use nasca::io::citation_reader::{
    AnchorRules, AnchorTarget, CitationReader, ElementRequest, ElementResult,
};

const DYNAMIC_PATH: &str = "/<dynamic-url>";

fn discover(files: &[(&str, &str)]) -> AdapterDiscovery {
    let (_dir, repo) = write_repo(files);
    RustAxumAdapter.discover(&repo, &[]).expect("discover")
}

fn route_pairs(discovery: &AdapterDiscovery) -> Vec<(Method, String)> {
    let mut pairs: Vec<(Method, String)> = discovery
        .routes
        .iter()
        .map(|route| (route.method, route.path.clone()))
        .collect();
    pairs.sort_by_key(|(method, path)| (method.rank(), path.clone()));
    pairs
}

fn find_route(discovery: &AdapterDiscovery, method: Method, path: &str) -> AdapterRoute {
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
        .clone()
}

fn find_exclusion<'a>(
    discovery: &'a AdapterDiscovery,
    method: Method,
    path: &str,
) -> &'a nasca::adapters::AdapterExclusion {
    discovery
        .exclusions
        .iter()
        .find(|exclusion| exclusion.method == method && exclusion.path == path)
        .unwrap_or_else(|| {
            let found: Vec<String> = discovery
                .exclusions
                .iter()
                .map(|exclusion| {
                    format!(
                        "{} {} ({})",
                        exclusion.method.as_str(),
                        exclusion.path,
                        exclusion.reason
                    )
                })
                .collect();
            panic!(
                "missing exclusion {} {path}; found {found:?}",
                method.as_str()
            )
        })
}

const AUTH_SOURCE: &str = r#"/// The MCP endpoint in public mode.
pub const MCP_PATH: &str = "/mcp";
"#;

const HTTP_SOURCE: &str = r#"use super::auth::{Auth, MCP_PATH};

pub const ROUTE: &str = "/students/{student}/mcp";

pub fn router() -> Router {
    let router = match self.state.mode {
        Mode::Loopback { .. } => Router::new().route(ROUTE, get(handle)),
        Mode::Public(_) => Router::new()
            .route(MCP_PATH, get(handle_public))
            .route(ROUTE, get(not_in_public_mode)),
    };
    router
}

async fn handle() {}
async fn handle_public() {}
async fn not_in_public_mode() {}
"#;

#[test]
fn const_paths_declared_in_another_module_are_discovered() {
    let discovery = discover(&[
        ("src/mcp/auth.rs", AUTH_SOURCE),
        ("src/mcp/http.rs", HTTP_SOURCE),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![
            (Method::Get, "/mcp".to_owned()),
            (Method::Get, "/students/{student}/mcp".to_owned()),
        ]
    );
    let mcp = find_route(&discovery, Method::Get, "/mcp");
    assert!(mcp.operation_citation.snippet.contains(".route(MCP_PATH"));
}

#[test]
fn any_method_registration_with_const_path_is_reported_not_silently_missed() {
    let source = r#"pub const MCP_PATH: &str = "/mcp";
fn router() -> Router {
    Router::new().route(MCP_PATH, any(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[("src/server.rs", source)]);
    assert!(discovery.routes.is_empty());
    // No ANY operation exists in the contract; the registration is surfaced
    // as an exclusion at the folded path instead of disappearing.
    let exclusion = find_exclusion(&discovery, Method::Get, "/mcp");
    assert_eq!(exclusion.reason, "unresolved_method_router");
}

#[test]
fn unfoldable_path_expression_is_reported_as_dynamic_url() {
    let source = r#"fn router(path: &str) -> Router {
    Router::new().route(path, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[("src/server.rs", source)]);
    assert!(discovery.routes.is_empty());
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, "dynamic_url");
}

#[test]
fn ambiguous_const_values_fail_closed_instead_of_guessing() {
    // Two cfg alternatives declare one name with different values: the value
    // cannot be known statically, so no route is invented.
    let source = r#"use crate::a::PATH;
fn router() -> Router {
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/main.rs", source),
        (
            "src/a.rs",
            "#[cfg(feature = \"x\")]\npub const PATH: &str = \"/a\";\n#[cfg(not(feature = \"x\"))]\npub const PATH: &str = \"/b\";\n",
        ),
    ]);
    assert!(discovery.routes.is_empty());
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, "dynamic_url");
}

#[test]
fn concat_const_path_expression_is_folded() {
    let source = r#"const RUNS: &str = concat!("/api", "/runs");
fn router() -> Router {
    Router::new().route(RUNS, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[("src/server.rs", source)]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/api/runs".to_owned())]
    );
}

// ---------------------------------------------------------------------------
// Anchor gate regressions: an emitted route the anchor deterministically
// drops never completes its lease (review round 2, NEW-1/NEW-2).
// ---------------------------------------------------------------------------

fn discover_kept(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf, AdapterDiscovery) {
    let (dir, repo) = write_repo(files);
    let discovery = RustAxumAdapter.discover(&repo, &[]).expect("discover");
    (dir, repo, discovery)
}

fn gate(repo: &Path, route: &AdapterRoute) -> ElementResult {
    let reader = CitationReader::new(repo).expect("citation reader");
    let rules = AnchorRules::empty();
    let request = ElementRequest::new(
        "issue155",
        ElementKind::Operation,
        "/paths",
        SourceKind::LlmDraft,
        route.operation_citation.clone(),
        AnchorTarget::operation(route.method.as_str(), &route.path),
    );
    reader.verify_element_citation(&request, &rules)
}

/// Every emitted route must survive the operation anchor gate: a route the
/// anchor deterministically drops would never complete its lease.
fn assert_routes_anchor(repo: &Path, discovery: &AdapterDiscovery) {
    for route in &discovery.routes {
        let result = gate(repo, route);
        assert!(
            result.is_kept(),
            "route {} {} does not anchor: {result:?}",
            route.method.as_str(),
            route.path
        );
    }
}

#[test]
fn comments_around_the_path_argument_still_anchor() {
    let source = r#"const PATH: &str = "/x";
const OTHER: &str = "/y";
fn router() -> Router {
    Router::new()
        .route(/* why */ PATH, get(handle))
        .route(OTHER /* why */, get(handle_second))
}
async fn handle() {}
async fn handle_second() {}
"#;
    let (_dir, repo, discovery) = discover_kept(&[("src/server.rs", source)]);
    assert_eq!(
        route_pairs(&discovery),
        vec![
            (Method::Get, "/x".to_owned()),
            (Method::Get, "/y".to_owned()),
        ]
    );
    assert_routes_anchor(&repo, &discovery);
}

#[test]
fn hashed_raw_inside_concat_or_parens_is_excluded_not_doomed() {
    let source = r##"fn router() -> Router {
    Router::new()
        .route(concat!(r#"/api"#, "/runs"), get(runs))
        .route((r#"/paren"#), get(paren))
}
async fn runs() {}
async fn paren() {}
"##;
    let (_dir, repo, discovery) = discover_kept(&[("src/server.rs", source)]);
    // The anchor's comment stripper cuts at `#`, so these can never anchor:
    // they must be reported instead of emitted as doomed routes.
    assert!(discovery.routes.is_empty());
    for path in ["/api/runs", "/paren"] {
        let exclusion = find_exclusion(&discovery, Method::Get, path);
        assert_eq!(exclusion.reason, "operation_anchor_unavailable");
    }
    assert_routes_anchor(&repo, &discovery);
}

#[test]
fn raw_identifier_const_path_is_excluded_not_doomed() {
    let source = r#"const r#type: &str = "/raw";
fn router() -> Router {
    Router::new().route(r#type, get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo, discovery) = discover_kept(&[("src/server.rs", source)]);
    assert!(discovery.routes.is_empty());
    let exclusion = find_exclusion(&discovery, Method::Get, "/raw");
    assert_eq!(exclusion.reason, "operation_anchor_unavailable");
    assert_routes_anchor(&repo, &discovery);
}

#[test]
fn escaped_literal_path_anchors_at_its_runtime_value() {
    let source = r#"fn router() -> Router {
    Router::new().route("/a\u{2f}b", get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo, discovery) = discover_kept(&[("src/server.rs", source)]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/a/b".to_owned())]
    );
    assert_routes_anchor(&repo, &discovery);
}

#[test]
fn nested_module_const_does_not_shadow_a_used_const() {
    let http = r#"use super::auth::MCP_PATH;
mod fixtures {
    pub const MCP_PATH: &str = "/fixture";
}
fn router() -> Router {
    Router::new().route(MCP_PATH, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[("src/mcp/auth.rs", AUTH_SOURCE), ("src/mcp/http.rs", http)]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/mcp".to_owned())]
    );
}

#[test]
fn function_local_const_does_not_shadow_a_module_const() {
    let http = r#"use super::auth::MCP_PATH;
fn helper() {
    const MCP_PATH: &str = "/helper";
    let _ = MCP_PATH;
}
fn router() -> Router {
    Router::new().route(MCP_PATH, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[("src/mcp/auth.rs", AUTH_SOURCE), ("src/mcp/http.rs", http)]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/mcp".to_owned())]
    );
}

#[test]
fn function_local_const_in_the_route_scope_wins() {
    let source = r#"const PATH: &str = "/module";
fn router() -> Router {
    const PATH: &str = "/local";
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[("src/server.rs", source)]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/local".to_owned())]
    );
}

#[test]
fn super_path_resolves_to_the_parent_module_file() {
    let http = r#"fn router() -> Router {
    Router::new().route(super::PATH, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/mcp.rs", "pub const PATH: &str = \"/mcp\";\n"),
        ("src/mcp/http.rs", http),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/mcp".to_owned())]
    );
}

#[test]
fn self_path_does_not_see_sibling_module_files() {
    let http = r#"pub const PATH: &str = "/http";
fn router() -> Router {
    Router::new().route(self::PATH, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/mcp/http.rs", http),
        ("src/mcp/auth.rs", "pub const PATH: &str = \"/auth\";\n"),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/http".to_owned())]
    );
}

// ---------------------------------------------------------------------------
// Review round 3: trivia handling and name-resolution regressions.
// ---------------------------------------------------------------------------

#[test]
fn concat_with_trivia_before_the_comma_is_discovered_and_anchors() {
    let source = r#"fn router() -> Router {
    Router::new()
        .route(concat!("/api", "/runs") , get(runs))
        .route(concat!("/api", "/block") /* post */, get(block))
        .route(concat!("/api", "/line") // post
            , get(line))
}
async fn runs() {}
async fn block() {}
async fn line() {}
"#;
    let (_dir, repo, discovery) = discover_kept(&[("src/server.rs", source)]);
    for path in ["/api/runs", "/api/block", "/api/line"] {
        find_route(&discovery, Method::Get, path);
    }
    assert_routes_anchor(&repo, &discovery);
}

#[test]
fn comments_with_odd_quotes_around_the_path_still_anchor() {
    let source = r#"const PATH: &str = "/x";
fn router() -> Router {
    Router::new()
        .route(/* " */ PATH, get(handle))
        .route(PATH, /* "note */ get(handle_second))
        .route(concat!(/* " */ "/api", "/runs"), get(runs))
}
async fn handle() {}
async fn handle_second() {}
async fn runs() {}
"#;
    let (_dir, repo, discovery) = discover_kept(&[("src/server.rs", source)]);
    for path in ["/x", "/api/runs"] {
        find_route(&discovery, Method::Get, path);
    }
    assert_routes_anchor(&repo, &discovery);
}

#[test]
fn comments_the_anchor_stripper_cuts_are_excluded_not_doomed() {
    let source = r##"const A: &str = "/a";
const B: &str = "/b";
const C: &str = "/c";
fn router() -> Router {
    Router::new()
        .route(/* // */ A, get(a))
        .route(B /* #note */, get(b))
        .route(C /* r#"fake"# */, get(c))
}
async fn a() {}
async fn b() {}
async fn c() {}
"##;
    let (_dir, repo, discovery) = discover_kept(&[("src/server.rs", source)]);
    assert!(discovery.routes.is_empty());
    for path in ["/a", "/b", "/c"] {
        let exclusion = find_exclusion(&discovery, Method::Get, path);
        assert_eq!(exclusion.reason, "operation_anchor_unavailable");
    }
    assert_routes_anchor(&repo, &discovery);
}

#[test]
fn path_strings_the_anchor_stripper_cuts_are_excluded_not_doomed() {
    let source = r#"fn router() -> Router {
    Router::new()
        .route("/a#b", get(hash))
        .route("/c//d", get(slashes))
}
async fn hash() {}
async fn slashes() {}
"#;
    let (_dir, repo, discovery) = discover_kept(&[("src/server.rs", source)]);
    assert!(discovery.routes.is_empty());
    for path in ["/a#b", "/c//d"] {
        let exclusion = find_exclusion(&discovery, Method::Get, path);
        assert_eq!(exclusion.reason, "operation_anchor_unavailable");
    }
    assert_routes_anchor(&repo, &discovery);
}

#[test]
fn escaped_spellings_of_hash_and_double_slash_still_anchor() {
    let source = r#"fn router() -> Router {
    Router::new()
        .route("/a\u{23}b", get(hash))
        .route("/c\u{2f}\u{2f}d", get(slashes))
}
async fn hash() {}
async fn slashes() {}
"#;
    let (_dir, repo, discovery) = discover_kept(&[("src/server.rs", source)]);
    assert_eq!(
        route_pairs(&discovery),
        vec![
            (Method::Get, "/a#b".to_owned()),
            (Method::Get, "/c//d".to_owned()),
        ]
    );
    assert_routes_anchor(&repo, &discovery);
}

#[test]
fn function_local_use_shadows_a_module_const() {
    let server = r#"const PATH: &str = "/module";
fn router() -> Router {
    use crate::other::PATH;
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/server.rs", server),
        ("src/other.rs", "pub const PATH: &str = \"/imported\";\n"),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/imported".to_owned())]
    );
}

#[test]
fn nested_block_use_shadows_a_module_const() {
    let server = r#"const PATH: &str = "/module";
fn router() -> Router {
    {
        use crate::other::PATH;
        Router::new().route(PATH, get(handle))
    }
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/server.rs", server),
        ("src/other.rs", "pub const PATH: &str = \"/imported\";\n"),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/imported".to_owned())]
    );
}

#[test]
fn module_level_use_disambiguates_imported_constants() {
    let server = r#"use crate::b::PATH;
fn router() -> Router {
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/server.rs", server),
        ("src/a.rs", "pub const PATH: &str = \"/a\";\n"),
        ("src/b.rs", "pub const PATH: &str = \"/b\";\n"),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/b".to_owned())]
    );
}

#[test]
fn self_sub_path_from_a_non_module_file_uses_its_own_directory() {
    let server = r#"fn router() -> Router {
    Router::new().route(self::sub::PATH, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/server.rs", server),
        ("src/server/sub.rs", "pub const PATH: &str = \"/right\";\n"),
        ("src/sub.rs", "pub const PATH: &str = \"/wrong\";\n"),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/right".to_owned())]
    );
}

#[test]
fn self_sub_path_from_a_module_file_uses_its_directory() {
    let server = r#"fn router() -> Router {
    Router::new().route(self::sub::PATH, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/server/mod.rs", server),
        ("src/server/sub.rs", "pub const PATH: &str = \"/right\";\n"),
        ("src/sub.rs", "pub const PATH: &str = \"/wrong\";\n"),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/right".to_owned())]
    );
}

// ---------------------------------------------------------------------------
// Review round 4: use-tree prefix leaks, inline-module `super`, and name
// resolution corners.
// ---------------------------------------------------------------------------

#[test]
fn use_group_sibling_does_not_leak_its_prefix() {
    // `Q` is `crate::Q`, not `crate::a::Q`: the `a` from the previous group
    // item must not stay in the prefix.
    let discovery = discover(&[
        (
            "src/server.rs",
            r#"use crate::{a::P, Q};
fn router() -> Router { Router::new().route(Q, get(handle)) }
async fn handle() {}
"#,
        ),
        ("src/lib.rs", "pub const Q: &str = \"/right\";\n"),
        (
            "src/a.rs",
            "pub const P: &str = \"/p\";\npub const Q: &str = \"/wrong-a\";\n",
        ),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/right".to_owned())]
    );
}

#[test]
fn use_group_sibling_does_not_hide_the_next_import() {
    // `ROOT` is `super::ROOT`, not `super::auth::ROOT`.
    let http = r#"use super::{auth::MCP_PATH, ROOT};
fn router() -> Router {
    Router::new().route(MCP_PATH, get(handle)).route(ROOT, get(root))
}
async fn handle() {}
async fn root() {}
"#;
    let discovery = discover(&[
        ("src/mcp/http.rs", http),
        ("src/mcp/auth.rs", "pub const MCP_PATH: &str = \"/mcp\";\n"),
        ("src/mcp.rs", "pub const ROOT: &str = \"/root\";\n"),
        ("src/mcp/auth/ROOT.rs", ""),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![
            (Method::Get, "/mcp".to_owned()),
            (Method::Get, "/root".to_owned()),
        ]
    );
}

#[test]
fn nested_use_group_keeps_each_items_own_prefix() {
    // `e` is `crate::a::c::e`, not `crate::a::c::d::e`: the `d` from the
    // previous nested item must not leak into its sibling.
    let discovery = discover(&[
        (
            "src/server.rs",
            r#"use crate::a::{c::{d::P, e}};
fn router() -> Router { Router::new().route(e, get(handle)) }
async fn handle() {}
"#,
        ),
        ("src/a/c.rs", "pub const e: &str = \"/e\";\n"),
        (
            "src/a/c/d.rs",
            "pub const P: &str = \"/p\";\npub const e: &str = \"/wrong-e\";\n",
        ),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/e".to_owned())]
    );
}

#[test]
fn super_inside_an_inline_module_resolves_within_that_module() {
    // `super::PATH` inside `b` is `a::PATH` ("/a"), never the crate-root
    // decoy ("/root") that a file-only parent mapping would pick.
    let server = r#"mod a {
    pub const PATH: &str = "/a";
    mod b {
        fn router() -> Router { Router::new().route(super::PATH, get(handle)) }
    }
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/server.rs", server),
        ("src/lib.rs", "pub const PATH: &str = \"/root\";\n"),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/a".to_owned())]
    );
}

#[test]
fn nested_super_from_inline_modules_walks_out_one_module_at_a_time() {
    // `super::super::PATH` from `c` is `a::PATH`, not `b::PATH` and never the
    // crate-root decoy.
    let server = r#"mod a {
    pub const PATH: &str = "/a";
    mod b {
        pub const PATH: &str = "/b";
        mod c {
            fn router() -> Router { Router::new().route(super::super::PATH, get(handle)) }
        }
    }
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/server.rs", server),
        ("src/lib.rs", "pub const PATH: &str = \"/root\";\n"),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/a".to_owned())]
    );
}

#[test]
fn inner_const_wins_over_an_outer_use() {
    let server = r#"use crate::other::PATH;
fn router() -> Router {
    const PATH: &str = "/local";
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/server.rs", server),
        ("src/other.rs", "pub const PATH: &str = \"/imported\";\n"),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/local".to_owned())]
    );
}

#[test]
fn const_in_an_inner_block_wins_over_an_outer_use() {
    let server = r#"use crate::other::PATH;
fn router() -> Router {
    {
        const PATH: &str = "/local";
        Router::new().route(PATH, get(handle))
    }
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/server.rs", server),
        ("src/other.rs", "pub const PATH: &str = \"/imported\";\n"),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/local".to_owned())]
    );
}

#[test]
fn static_lifetime_is_not_mistaken_for_a_static_declaration() {
    // `&'static str` used to record a bogus binding named `str` carrying
    // PATH's value, making the real `str` constant ambiguous.
    let source = r#"const PATH: &'static str = "/x";
const str: &str = "/str";
fn router() -> Router { Router::new().route(str, get(handle)) }
async fn handle() {}
"#;
    let discovery = discover(&[("src/server.rs", source)]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/str".to_owned())]
    );
}

#[test]
fn external_use_qualifier_does_not_adopt_an_unrelated_local_const() {
    let server = r#"use external_crate::PATH;
fn router() -> Router { Router::new().route(PATH, get(handle)) }
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/server.rs", server),
        ("src/other.rs", "pub const PATH: &str = \"/local\";\n"),
    ]);
    assert!(discovery.routes.is_empty());
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, "dynamic_url");
}

// ---------------------------------------------------------------------------
// Review round 5: inline modules shadow same-named file modules, and a file
// module target must not accept members of its inline submodules.
// ---------------------------------------------------------------------------

#[test]
fn fn_local_inline_module_shadows_a_file_module_of_the_same_name() {
    // Valid Rust: inside `f`, `a::P` is the fn-local `mod a` ("/inline");
    // outside it, `mod a;` is the file module ("/file").
    let server = r#"mod a;
fn f() {
    mod a { pub const P: &str = "/inline"; }
    let _ = Router::new().route(a::P, get(handle));
}
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/server.rs", server),
        ("src/server/a.rs", "pub const P: &str = \"/file\";\n"),
    ]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/inline".to_owned())]
    );
}

#[test]
fn inline_module_in_scope_is_not_replaced_by_an_undeclared_file_module() {
    // `mod a` is inline, so `src/server/a.rs` is not part of the crate even
    // though it exists: `a::P` must never fold to its decoy value.
    let server = r#"mod a { pub const P: &str = "/inline"; }
fn f() { let _ = Router::new().route(a::P, get(handle)); }
async fn handle() {}
"#;
    let discovery = discover(&[
        ("src/server.rs", server),
        ("src/server/a.rs", "pub const P: &str = \"/file-decoy\";\n"),
    ]);
    let pairs = route_pairs(&discovery);
    assert!(
        !pairs.iter().any(|(_, path)| path == "/file-decoy"),
        "decoy file module adopted: {pairs:?}"
    );
    assert!(
        pairs.iter().any(|(_, path)| path == "/inline")
            || discovery
                .exclusions
                .iter()
                .any(|exclusion| exclusion.reason == "dynamic_url"),
        "expected /inline or a dynamic_url exclusion, got {pairs:?} with exclusions {:?}",
        discovery
            .exclusions
            .iter()
            .map(|exclusion| (&exclusion.path, &exclusion.reason))
            .collect::<Vec<_>>()
    );
}

#[test]
fn super_from_an_inline_module_ignores_that_modules_own_const() {
    // rustc: `super::P` from `f` inside `a` is the file module's P ("/top"),
    // not `a`'s P ("/inline").
    let server = r#"const P: &str = "/top";
mod a {
    const P: &str = "/inline";
    fn f() { let _ = Router::new().route(super::P, get(handle)); }
}
async fn handle() {}
"#;
    let discovery = discover(&[("src/server.rs", server)]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/top".to_owned())]
    );
}

#[test]
fn self_path_at_file_scope_ignores_a_nested_inline_const() {
    let server = r#"const P: &str = "/top";
mod a { const P: &str = "/inline"; }
fn f() { let _ = Router::new().route(self::P, get(handle)); }
async fn handle() {}
"#;
    let discovery = discover(&[("src/server.rs", server)]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/top".to_owned())]
    );
}

#[test]
fn super_super_from_an_inline_module_ignores_nested_inline_consts() {
    let server = r#"const P: &str = "/top";
mod a {
    const P: &str = "/inline-a";
    mod b {
        const P: &str = "/inline-b";
        fn f() { let _ = Router::new().route(super::super::P, get(handle)); }
    }
}
async fn handle() {}
"#;
    let discovery = discover(&[("src/server.rs", server)]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/top".to_owned())]
    );
}
