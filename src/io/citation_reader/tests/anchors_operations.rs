use super::*;
use crate::core::evidence::ElementKind;

#[test]
fn operation_anchor_matches_axum_const_route_paths() {
    // A constant declared in the span resolves exactly.
    let declared = "\
const MCP_PATH: &str = \"/mcp\";
fn router() -> Router {
    Router::new().route(MCP_PATH, get(handle))
}";
    assert!(operation_anchor_matches(declared, "GET", "/mcp"));
    assert!(!operation_anchor_matches(declared, "GET", "/other"));
    assert!(!operation_anchor_matches(declared, "POST", "/mcp"));

    // A constant declared elsewhere is opaque: the registration itself
    // anchors, like a Go constant operand.
    let opaque = "Router::new().route(MCP_PATH, get(handle))";
    assert!(operation_anchor_matches(opaque, "GET", "/mcp"));
    assert!(operation_anchor_matches(opaque, "GET", "/anything"));
    assert!(!operation_anchor_matches(opaque, "POST", "/anything"));

    // Qualified constants and parenthesized literals are registrations.
    assert!(operation_anchor_matches(
        "Router::new().route(crate::api::ROUTE, get(handle))",
        "GET",
        "/api/route"
    ));
    assert!(operation_anchor_matches(
        "Router::new().route((\"/api/route\"), get(handle))",
        "GET",
        "/api/route"
    ));
    // `concat!` literal chunks must be consistent.
    assert!(operation_anchor_matches(
        "Router::new().route(concat!(\"/api\", \"/runs\"), get(handle))",
        "GET",
        "/api/runs"
    ));
    assert!(!operation_anchor_matches(
        "Router::new().route(concat!(\"/api\", \"/runs\"), get(handle))",
        "GET",
        "/api/other"
    ));
    // Call operands are not constants: fail closed.
    assert!(!operation_anchor_matches(
        "Router::new().route(build_path(), get(handle))",
        "GET",
        "/api/runs"
    ));
    // Trivia between `concat!` and the comma must not turn the closing
    // quote into a string opener (which would mask the rest).
    for trailing in ["", " ", " /* post */", " // post\n"] {
        let declaration =
            format!("Router::new().route(concat!(\"/api\", \"/runs\"){trailing}, get(handle))");
        assert!(
            operation_anchor_matches(&declaration, "GET", "/api/runs"),
            "concat! with {trailing:?} before the comma"
        );
    }
    // Rust comments are trivia for the method matcher: an odd quote or a
    // comment marker inside one must not mask the method expression.
    for comment in ["/* \" */", "/* // */", "/* #note */", "/* r#\"fake\"# */"] {
        let declaration = format!("Router::new().route(PATH, {comment} get(handle))");
        assert!(
            operation_anchor_matches(&declaration, "GET", "/x"),
            "method after {comment:?}"
        );
        let declaration = format!("Router::new().route({comment} PATH, get(handle))");
        assert!(
            operation_anchor_matches(&declaration, "GET", "/x"),
            "path after {comment:?}"
        );
    }
}
#[test]
fn operation_anchor_matches_axum_route_and_chained_methods() {
    let server = "\
let app = Router::new()
    .route(\"/api/runs\", get(get_runs).post(post_run))
    .route(
        \"/api/operators\",
        get(list_operators).delete(delete_operator),
    );
";
    let (_dir, reader) = repo_with_file("server.rs", server);
    let rules = AnchorRules::empty();

    let line2 = cite(
        "server.rs",
        2,
        2,
        "    .route(\"/api/runs\", get(get_runs).post(post_run))",
    );
    for method in ["GET", "get", "POST", "post"] {
        let result = reader.verify_element_citation(
            &request(
                "route:/api/runs",
                ElementKind::Operation,
                "/paths/~1api~1runs/get",
                line2.clone(),
                AnchorTarget::operation(method, "/api/runs"),
            ),
            &rules,
        );
        assert!(
            result.is_kept(),
            "method {method} should anchor: {result:?}"
        );
    }
    for (method, path) in [
        ("DELETE", "/api/runs"),
        ("GET", "/api/operators"),
        ("GET", "/api/runs/{id}"),
        ("GET", "/api"),
    ] {
        let result = reader.verify_element_citation(
            &request(
                "route:/api/runs",
                ElementKind::Operation,
                "/paths",
                line2.clone(),
                AnchorTarget::operation(method, path),
            ),
            &rules,
        );
        let dropped = result.drop_record().expect("should drop");
        assert_eq!(dropped.drop_reason, DropReason::AnchorMismatch);
        assert_eq!(dropped.element_kind, ElementKind::Operation);
    }

    // Multiline `.route(` registration with chained get().delete().
    let multiline_snippet = "    .route(\n        \"/api/operators\",\n        get(list_operators).delete(delete_operator),\n    );";
    let multiline = cite("server.rs", 3, 6, multiline_snippet);
    for method in ["GET", "DELETE"] {
        let result = reader.verify_element_citation(
            &request(
                "route:/api/operators",
                ElementKind::Operation,
                "/paths/~1api~1operators",
                multiline.clone(),
                AnchorTarget::operation(method, "/api/operators"),
            ),
            &rules,
        );
        assert!(result.is_kept(), "method {method}: {result:?}");
    }
    let result = reader.verify_element_citation(
        &request(
            "route:/api/operators",
            ElementKind::Operation,
            "/paths/~1api~1operators",
            multiline,
            AnchorTarget::operation("POST", "/api/operators"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Path parameter routes are not anchored by their prefix, and a path
    // containing `get` cannot satisfy method GET by itself.
    let other = "let app = Router::new()\n    .route(\"/api/runs/{id}\", get(get_run))\n    .route(\"/api/get\", post(post_get));\n";
    let (_dir, reader) = repo_with_file("routes.rs", other);
    let result = reader.verify_element_citation(
        &request(
            "route:/api/runs",
            ElementKind::Operation,
            "/paths",
            cite(
                "routes.rs",
                2,
                2,
                "    .route(\"/api/runs/{id}\", get(get_run))",
            ),
            AnchorTarget::operation("GET", "/api/runs"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    let result = reader.verify_element_citation(
        &request(
            "route:/api/get",
            ElementKind::Operation,
            "/paths",
            cite(
                "routes.rs",
                3,
                3,
                "    .route(\"/api/get\", post(post_get));",
            ),
            AnchorTarget::operation("GET", "/api/get"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn operation_anchor_matches_template_accepts_framework_path_spellings() {
    // Axum-style template in source, normalized template in the spec.
    let rust = "    .route(\"/users/:id\", get(get_user))";
    assert!(operation_anchor_matches_template(
        rust,
        "GET",
        "/users/{id}",
        AnchorLanguage::Rust
    ));
    assert!(!operation_anchor_matches_template(
        rust,
        "POST",
        "/users/{id}",
        AnchorLanguage::Rust
    ));
    assert!(!operation_anchor_matches_template(
        rust,
        "GET",
        "/users/{other}",
        AnchorLanguage::Rust
    ));
    // Exact templates still match without the normalization fallback.
    assert!(operation_anchor_matches_template(
        "    .route(\"/users/{id}\", get(get_user))",
        "GET",
        "/users/{id}",
        AnchorLanguage::Rust
    ));
    // Express spelling under JavaScript scanning.
    let js = "app.get('/users/:id', getUser);";
    assert!(operation_anchor_matches_template(
        js,
        "GET",
        "/users/{id}",
        AnchorLanguage::JavaScript
    ));
    // A mounted router declares only its suffix.
    let mounted = "router.get(\"/:id\", (req, res) => res.json({}));";
    assert!(operation_anchor_matches_template(
        mounted,
        "GET",
        "/products/{id}",
        AnchorLanguage::JavaScript
    ));
    assert!(!operation_anchor_matches_template(
        mounted,
        "POST",
        "/products/{id}",
        AnchorLanguage::JavaScript
    ));
    assert!(!operation_anchor_matches_template(
        "router.get(\"/other\", handler);",
        "GET",
        "/products/{id}",
        AnchorLanguage::JavaScript
    ));
}
#[test]
fn operation_anchor_matches_axum_fallback_declarations() {
    let server = "\
let app = Router::new()
    .route(\"/api/runs\", get(get_runs))
    .fallback(static_fallback)
    .fallback_service(serve_dir());
";
    let (_dir, reader) = repo_with_file("server.rs", server);
    let rules = AnchorRules::empty();

    for (line, snippet) in [
        (3, "    .fallback(static_fallback)"),
        (4, "    .fallback_service(serve_dir());"),
    ] {
        let citation = cite("server.rs", line, line, snippet);
        for method in ["GET", "get"] {
            let result = reader.verify_element_citation(
                &request(
                    "route:GET /*",
                    ElementKind::Operation,
                    "/paths",
                    citation.clone(),
                    AnchorTarget::operation(method, "/*"),
                ),
                &rules,
            );
            assert!(
                result.is_kept(),
                "fallback line {line} method {method}: {result:?}"
            );
        }
        for (method, path) in [("POST", "/*"), ("GET", "/"), ("GET", "/api/runs")] {
            let result = reader.verify_element_citation(
                &request(
                    "route:GET /*",
                    ElementKind::Operation,
                    "/paths",
                    citation.clone(),
                    AnchorTarget::operation(method, path),
                ),
                &rules,
            );
            assert_eq!(
                result.drop_record().map(|d| d.drop_reason),
                Some(DropReason::AnchorMismatch),
                "method {method} path {path} must not anchor on fallback"
            );
        }
    }

    // String literals and unbalanced declarations fail closed.
    assert!(!operation_anchor_matches(
        "let s = \".fallback(static_fallback)\";",
        "GET",
        "/*"
    ));
    assert!(!operation_anchor_matches(
        "app.fallback(static_fallback",
        "GET",
        "/*"
    ));
    assert!(!operation_anchor_matches(
        &strip_comments("// .fallback(static_fallback)\nlet x = 1;", true),
        "GET",
        "/*"
    ));
    assert!(!operation_anchor_matches(
        "let x = 1; /* .fallback(static_fallback) */",
        "GET",
        "/*"
    ));
}
#[test]
fn operation_anchor_requires_path_and_method_in_same_route_declaration() {
    let server = "\
let app = Router::new()
    .route(\"/api/runs\", post(create_run))
    .route(\"/api/users\", get(list_users));
";
    let (_dir, reader) = repo_with_file("server.rs", server);
    let rules = AnchorRules::empty();
    let span = cite(
        "server.rs",
        2,
        3,
        "    .route(\"/api/runs\", post(create_run))\n    .route(\"/api/users\", get(list_users));",
    );
    let verify = |method: &str, path: &str| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                span.clone(),
                AnchorTarget::operation(method, path),
            ),
            &rules,
        )
    };

    // Same-declaration path+method pairs pass.
    assert!(verify("POST", "/api/runs").is_kept());
    assert!(verify("GET", "/api/users").is_kept());

    // Cross-route pairs must not combine path from one route with method
    // from another.
    for (method, path) in [("GET", "/api/runs"), ("POST", "/api/users")] {
        let result = verify(method, path);
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "cross-route {method} {path} must fail"
        );
    }

    // A standalone method token outside any route declaration cannot
    // combine with a matching path inside one.
    let mixed = "\
let app = Router::new()
    .route(\"/api/runs\", post(create_run));
async fn get() {}
";
    let (_dir, reader) = repo_with_file("mixed.rs", mixed);
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Operation,
            "/paths",
            cite(
                "mixed.rs",
                2,
                3,
                "    .route(\"/api/runs\", post(create_run));\nasync fn get() {}",
            ),
            AnchorTarget::operation("GET", "/api/runs"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
