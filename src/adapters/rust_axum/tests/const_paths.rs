use super::super::*;
use super::*;

#[test]
fn const_path_operation_citation_passes_gate() {
    let source = r#"const MCP_PATH: &str = "/mcp";
fn router() -> Router {
    Router::new().route(MCP_PATH, get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/mcp".to_owned())]
    );
    let route = discovery
        .routes
        .iter()
        .find(|route| route.path == "/mcp")
        .expect("const route");
    // Before the anchor learned constant operands this was deterministically
    // dropped at submission (`AnchorMismatch`), so the task never completed.
    assert_operation_citation_passes_gate(&repo, route);
}

#[test]
fn const_paths_fold_across_files() {
    let auth = "pub const MCP_PATH: &str = \"/mcp\";\n";
    let http = r#"use super::auth::MCP_PATH;
pub const ROUTE: &str = "/students/{student}/mcp";
fn router() -> Router {
    Router::new()
        .route(ROUTE, get(handle))
        .route(MCP_PATH, get(handle_public))
}
async fn handle() {}
async fn handle_public() {}
"#;
    let (_dir, repo) = write_repo(&[("src/mcp/auth.rs", auth), ("src/mcp/http.rs", http)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(
        route_pairs(&discovery),
        vec![
            (Method::Get, "/mcp".to_owned()),
            (Method::Get, "/students/{student}/mcp".to_owned()),
        ]
    );
    for route in &discovery.routes {
        assert_citation_matches(&repo, &route.operation_citation);
    }
}

#[test]
fn unfoldable_path_expression_is_reported_as_dynamic_url() {
    let source = r#"fn build(path: &str) -> Router {
    Router::new().route(path, get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty());
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
}

#[test]
fn ambiguous_const_path_values_fail_closed_as_dynamic() {
    let main = r#"use crate::a::PATH;
fn build() -> Router {
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
    // Two cfg alternatives declare the same name with different values:
    // the import cannot resolve to one value, so it fails closed.
    let (_dir, repo) = write_repo(&[
        ("src/main.rs", main),
        (
            "src/a.rs",
            "#[cfg(feature = \"x\")]\npub const PATH: &str = \"/a\";\n#[cfg(not(feature = \"x\"))]\npub const PATH: &str = \"/b\";\n",
        ),
    ]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty());
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
}

#[test]
fn const_path_expressions_fold_concat_and_static_bindings() {
    let source = r#"const RUNS: &str = concat!("/api", "/runs");
static HEALTH: &str = "/health";
fn build() -> Router {
    Router::new()
        .route(RUNS, get(runs))
        .route(HEALTH, get(health))
}
async fn runs() {}
async fn health() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(
        route_pairs(&discovery),
        vec![
            (Method::Get, "/api/runs".to_owned()),
            (Method::Get, "/health".to_owned()),
        ]
    );
}

#[test]
fn parenthesized_const_with_trailing_comment_folds() {
    let source = r#"const PATH: &str = "/x";
fn build() -> Router {
    Router::new().route((PATH) /* trailing */, get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/x".to_owned())]
    );
}

#[test]
fn any_method_registration_on_const_path_is_reported_not_expanded() {
    let source = r#"pub const MCP_PATH: &str = "/mcp";
fn router() -> Router {
    Router::new().route(MCP_PATH, any(handle))
}
async fn handle() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty());
    // `any(...)` has no concrete method and no `Method::Any` exists in the
    // contract: it stays one GET exclusion, at the folded path.
    let exclusion = find_exclusion(&discovery, Method::Get, "/mcp");
    assert_eq!(exclusion.reason, REASON_UNRESOLVED_METHOD_ROUTER);
}

#[test]
fn const_path_keeps_method_router_variable_exclusions() {
    let source = r#"const ITEM: &str = "/items/{id}";
fn build() -> Router {
    let method_router = get(get_item).post(post_item);
    Router::new().route(ITEM, method_router)
}
async fn get_item() {}
async fn post_item() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    let get = find_exclusion(&discovery, Method::Get, "/items/{id}");
    assert_eq!(get.reason, REASON_METHOD_ROUTER_VARIABLE);
    let post = find_exclusion(&discovery, Method::Post, "/items/{id}");
    assert_eq!(post.reason, REASON_METHOD_ROUTER_VARIABLE);
}

#[test]
fn const_path_templates_and_route_services_keep_their_exclusions() {
    let source = r#"const FILES: &str = "/files/{*rest}";
const OPERATOR: &str = "/operator";
fn build() -> Router {
    Router::new()
        .route(FILES, get(files))
        .route_service(OPERATOR, ServeFile::new("operator.html"))
}
async fn files() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    let files = find_exclusion(&discovery, Method::Get, "/files/{*rest}");
    assert_eq!(files.reason, REASON_UNSUPPORTED_PATH_TEMPLATE);
    let operator = find_exclusion(&discovery, Method::Get, "/operator");
    assert_eq!(operator.reason, REASON_ROUTE_SERVICE);
}

#[test]
fn const_path_cycles_fail_closed_as_dynamic() {
    let source = r#"const A: &str = B;
const B: &str = A;
fn build() -> Router {
    Router::new().route(A, get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty());
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
}

#[test]
fn same_file_const_shadows_a_tree_wide_binding() {
    let main = r#"const PATH: &str = "/main";
fn build() -> Router {
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/main.rs", main),
        ("src/other.rs", "pub const PATH: &str = \"/other\";\n"),
    ]);
    let discovery = discover(&repo, &[]);
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/main".to_owned())]
    );
    assert!(
        discovery
            .exclusions
            .iter()
            .all(|exclusion| exclusion.path != "/other")
    );
}

#[test]
fn const_in_macro_rules_template_is_not_folded() {
    let source = r#"macro_rules! routes {
    () => {
        const PATH: &str = "/from-macro";
    };
}
fn build() -> Router {
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty());
    // The template never runs, so PATH has no value: the registration is
    // dynamic, not `/from-macro`.
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
}

#[test]
fn qualified_const_path_ignores_same_file_shadow() {
    let main = r#"const PATH: &str = "/main";
fn build() -> Router {
    Router::new().route(crate::api::PATH, get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/main.rs", main),
        ("src/api.rs", "pub const PATH: &str = \"/api\";\n"),
    ]);
    let discovery = discover(&repo, &[]);
    // `crate::api::PATH` names src/api.rs, not the same-file `/main`.
    assert_eq!(
        route_pairs(&discovery),
        vec![(Method::Get, "/api".to_owned())]
    );
}

#[test]
fn qualified_const_paths_map_crate_and_super_modules() {
    let http = r#"fn build() -> Router {
    Router::new()
        .route(super::auth::MCP_PATH, get(handle))
        .route(crate::api::ROOT, get(root))
}
async fn handle() {}
async fn root() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/mcp/http.rs", http),
        ("src/mcp/auth.rs", "pub const MCP_PATH: &str = \"/mcp\";\n"),
        ("src/api/mod.rs", "pub const ROOT: &str = \"/api\";\n"),
    ]);
    let discovery = discover(&repo, &[]);
    assert_eq!(
        route_pairs(&discovery),
        vec![
            (Method::Get, "/api".to_owned()),
            (Method::Get, "/mcp".to_owned()),
        ]
    );
}

#[test]
fn failed_const_candidate_fails_the_whole_lookup() {
    let main = r#"fn build() -> Router {
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/main.rs", main),
        (
            "src/a.rs",
            "pub const PATH: &str = CYCLE;\npub const CYCLE: &str = PATH;\n",
        ),
        ("src/b.rs", "pub const PATH: &str = \"/b\";\n"),
    ]);
    let discovery = discover(&repo, &[]);
    // The cyclic candidate is not skipped in favour of `/b`.
    assert!(discovery.routes.is_empty());
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
}

#[test]
fn unfoldable_route_service_is_reported_as_dynamic_url() {
    let source = r#"fn build(path: &str) -> Router {
    Router::new().route_service(path, ServeFile::new("x"))
}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty());
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
}

#[test]
fn invalid_literal_path_is_invalid_url_not_dynamic() {
    let source = r#"fn build() -> Router {
    Router::new().route("no-leading-slash", get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty());
    let exclusion = find_exclusion(&discovery, Method::Get, INVALID_PATH);
    assert_eq!(exclusion.reason, REASON_INVALID_URL);
}

#[test]
fn static_mut_is_not_folded_to_its_initializer() {
    let source = r#"static mut HEALTH: &str = "/health";
fn build() -> Router {
    Router::new().route(HEALTH, get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    // A `static mut` can be reassigned before the route is registered.
    assert!(discovery.routes.is_empty());
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
}

#[test]
fn concat_rejects_constant_identifiers() {
    let source = r#"const BASE: &str = "/api";
const RUNS: &str = concat!(BASE, "/runs");
fn build() -> Router {
    Router::new().route(RUNS, get(handle))
}
async fn handle() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    // Rust's `concat!` only accepts literals; folding a constant there
    // would invent a value the compiler itself rejects.
    assert!(discovery.routes.is_empty());
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
}
