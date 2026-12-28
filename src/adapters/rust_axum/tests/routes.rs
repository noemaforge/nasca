use super::super::*;
use super::*;
use crate::core::discovery::DiscoverySource;
use std::fs;
use tempfile::tempdir;

#[test]
fn detect_finds_axum_dependency_or_router_usage() {
    let (_dir, empty) = write_repo(&[("README.md", "nothing here")]);
    assert!(!RustAxumAdapter.detect(&empty));

    let (_dir, cargo_repo) = write_repo(&[(
        "Cargo.toml",
        "[package]\nname = \"x\"\n\n[dependencies]\naxum = { version = \"0.8\" }\n",
    )]);
    assert!(RustAxumAdapter.detect(&cargo_repo));

    let (_dir, nested_cargo) =
        write_repo(&[("sim/Cargo.toml", "[dependencies]\naxum = \"0.8\"\n")]);
    assert!(RustAxumAdapter.detect(&nested_cargo));

    let (_dir, workspace_dep) =
        write_repo(&[("Cargo.toml", "[workspace.dependencies]\naxum = \"0.8\"\n")]);
    assert!(RustAxumAdapter.detect(&workspace_dep));

    let (_dir, dotted_dep) =
        write_repo(&[("sim/Cargo.toml", "[dependencies]\naxum.workspace = true\n")]);
    assert!(RustAxumAdapter.detect(&dotted_dep));

    let (_dir, rs_repo) = write_repo(&[(
        "src/main.rs",
        "use axum::{Router, routing::get};\nfn router() -> Router { Router::new().route(\"/x\", get(h)) }\n",
    )]);
    assert!(RustAxumAdapter.detect(&rs_repo));

    let (_dir, axum_path_repo) = write_repo(&[(
        "src/main.rs",
        "fn route() -> axum::Router { axum::Router::new() }\n",
    )]);
    assert!(RustAxumAdapter.detect(&axum_path_repo));

    let (_dir, non_axum) = write_repo(&[
        ("Cargo.toml", "[dependencies]\nserde = \"1\"\n"),
        ("src/lib.rs", "pub fn helper() -> u32 { 1 }\n"),
    ]);
    assert!(!RustAxumAdapter.detect(&non_axum));

    // Dependency-key false positives: exact key `axum` only.
    let (_dir, my_axum) = write_repo(&[(
        "Cargo.toml",
        "[dependencies]\nmy_axum = \"0.8\"\naxum_extra = \"0.1\"\n",
    )]);
    assert!(!RustAxumAdapter.detect(&my_axum));
    let (_dir, my_axum_table) =
        write_repo(&[("Cargo.toml", "[dependencies.my_axum]\nversion = \"0.8\"\n")]);
    assert!(!RustAxumAdapter.detect(&my_axum_table));

    // Identifier-boundary false positives in Rust source.
    let (_dir, axum_extra) = write_repo(&[(
        "src/main.rs",
        "use axum_extra::Router;\nfn f() { my_axum::routing::get(h); }\n",
    )]);
    assert!(!RustAxumAdapter.detect(&axum_extra));
    let (_dir, commented_use) = write_repo(&[("src/main.rs", "// use axum::Router;\nfn f() {}\n")]);
    assert!(!RustAxumAdapter.detect(&commented_use));

    // Bounded/skipped directories: vendor, node_modules, hidden, target,
    // and trees beyond the depth cap are not probed.
    let (_dir, vendor) = write_repo(&[(
        "vendor/crate/Cargo.toml",
        "[dependencies]\naxum = \"0.8\"\n",
    )]);
    assert!(!RustAxumAdapter.detect(&vendor));
    let (_dir, node_modules) = write_repo(&[(
        "node_modules/pkg/Cargo.toml",
        "[dependencies]\naxum = \"0.8\"\n",
    )]);
    assert!(!RustAxumAdapter.detect(&node_modules));
    let (_dir, git_dir) =
        write_repo(&[(".git/crate/Cargo.toml", "[dependencies]\naxum = \"0.8\"\n")]);
    assert!(!RustAxumAdapter.detect(&git_dir));
    let mut deep = "deep".to_owned();
    for _ in 0..=MAX_DETECT_DEPTH {
        deep.push_str("/d");
    }
    deep.push_str("/Cargo.toml");
    let (_dir, too_deep) = write_repo(&[(&deep, "[dependencies]\naxum = \"0.8\"\n")]);
    assert!(!RustAxumAdapter.detect(&too_deep));
}

#[test]
fn detect_bounds_number_of_source_files_read() {
    let dir = tempdir().expect("tempdir");
    for index in 0..MAX_DETECT_FILES {
        let name = format!("a{index:04}.rs");
        fs::write(dir.path().join(name), "pub fn helper() {}\n").expect("write file");
    }
    fs::write(dir.path().join("zzzz_axum.rs"), "use axum::Router;\n").expect("write axum file");
    assert!(!RustAxumAdapter.detect(dir.path()));
}

#[test]
fn scanner_handles_multiline_chained_nested_raw_strings_and_comments() {
    let source = r##"use axum::{Router, routing::{delete, get, post}};

fn build() -> Router {
    let _ = Router::new()
        .route("/api/runs", get(get_runs).post(post_run))
        .route(
            "/api/operator/presets/{name}",
            delete(delete_operator_preset),
        )
        .route(
            "/api/chain",
            get(chain_get)
                .post(chain_post)
                .patch(chain_patch),
        )
        .route(
            "/api/complex",
            get(complex_handler).post(
                // comment with ) and .route("/fake", get(fake))
                handler_with(/* ) */ "string ) .route(\"/fake\"", raw(r#" ) .route("/fake2") "#)),
            ),
        )
        .route(r#"/api/raw"#, get(raw_handler))
        .route("/api/comment", get(comment_handler) /* .route("/fake3", get(x)) */)
        .route("/api/not-route", axum::routing::get(routing_handler));
}
// .route("/in-comment", get(fake))
const _: &str = ".route(\"/in-string\", get(fake))";
macro_rules! template {
    () => {
        Router::new().route("/api/macro-template", get(macro_handler))
    };
}

async fn get_runs() {}
async fn post_run(
    State(st): State<AppState>,
    Json(req): Json<CreateRunRequest>,
) -> Result<Json<RunSummary>, ApiError> {
    let _ = (st, req);
    todo!()
}
async fn delete_operator_preset(
    State(st): State<AppState>,
    Path(name): Path<String>,
) -> Json<serde_json::Value> {
    let _ = (st, name);
    todo!()
}
async fn chain_get() {}
async fn chain_post() {}
async fn chain_patch() {}
async fn complex_handler() {}
fn handler_with(_: &str, _: &str) {}
fn raw(_: &str) {}
async fn raw_handler() {}
async fn comment_handler() {}
async fn routing_handler() {}
"##;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);

    // `r#"/api/raw"#` is discovered but cannot anchor through the
    // fail-closed comment stripper, so it is reported as an exclusion.
    let raw_exclusion = find_exclusion(&discovery, Method::Get, "/api/raw");
    assert_eq!(raw_exclusion.reason, REASON_OPERATION_ANCHOR_UNAVAILABLE);

    // The complex handler argument contains a hashed raw string
    // (`raw(r#"..."#)`), which the fail-closed stripper cuts at `#`: the
    // route declaration can never be balanced for the anchor, so both
    // operations are reported instead of being emitted doomed.
    for method in [Method::Get, Method::Post] {
        let complex_exclusion = find_exclusion(&discovery, method, "/api/complex");
        assert_eq!(
            complex_exclusion.reason,
            REASON_OPERATION_ANCHOR_UNAVAILABLE
        );
    }

    let pairs = route_pairs(&discovery);
    let expected = vec![
        (Method::Get, "/api/chain".to_owned()),
        (Method::Get, "/api/comment".to_owned()),
        (Method::Get, "/api/not-route".to_owned()),
        (Method::Get, "/api/runs".to_owned()),
        (Method::Post, "/api/chain".to_owned()),
        (Method::Post, "/api/runs".to_owned()),
        (Method::Patch, "/api/chain".to_owned()),
        (Method::Delete, "/api/operator/presets/{name}".to_owned()),
    ];
    assert_eq!(pairs, expected);

    // No fake routes from strings, comments or macro templates.
    for route in &discovery.routes {
        assert!(!route.path.starts_with("/fake"), "{route:?}");
        assert_ne!(route.path, "/in-comment");
        assert_ne!(route.path, "/api/macro-template");
        assert_ne!(route.path, "/in-string");
    }

    // Every citation points at exact source lines within the span cap.
    for route in &discovery.routes {
        assert_eq!(route.discovery_source, DiscoverySource::AdapterStatic);
        assert_citation_matches(&repo, &route.operation_citation);
        assert_citation_matches(&repo, &route.handler_citation);
    }

    // Chained methods share the route declaration citation.
    let get_runs = find_route(&discovery, Method::Get, "/api/runs");
    let post_run = find_route(&discovery, Method::Post, "/api/runs");
    assert_eq!(get_runs.operation_citation, post_run.operation_citation);
    assert!(
        get_runs
            .operation_citation
            .snippet
            .contains(".route(\"/api/runs\", get(get_runs).post(post_run))")
    );
    assert!(
        post_run
            .handler_citation
            .snippet
            .contains("async fn post_run(")
    );
    assert!(
        post_run
            .handler_citation
            .snippet
            .contains("Json(req): Json<CreateRunRequest>")
    );

    // Multiline route cites its full declaration span.
    let delete = find_route(&discovery, Method::Delete, "/api/operator/presets/{name}");
    assert!(
        delete
            .operation_citation
            .snippet
            .contains("\"/api/operator/presets/{name}\"")
    );
    assert!(
        delete
            .operation_citation
            .snippet
            .contains("delete(delete_operator_preset)")
    );
    assert_eq_line_diff(&delete.operation_citation, 3);
    assert!(
        delete
            .handler_citation
            .snippet
            .contains("async fn delete_operator_preset(")
    );

    // Non-hashed raw-string paths still resolve handler citations.
    let not_route = find_route(&discovery, Method::Get, "/api/not-route");
    assert!(
        not_route
            .handler_citation
            .snippet
            .contains("async fn routing_handler()")
    );
}

#[test]
fn citation_gate_accepts_normal_routes_and_long_routes_fail_closed() {
    let normal_source = "\
use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route(\"/api/normal\", get(normal_handler))
}
async fn normal_handler() {}
";
    let (_dir, repo) = write_repo(&[("src/server.rs", normal_source)]);
    let discovery = discover(&repo, &[]);
    let normal = find_route(&discovery, Method::Get, "/api/normal");
    assert_citation_matches(&repo, &normal.operation_citation);
    assert_operation_citation_passes_gate(&repo, normal);

    // Methods are far from the path line, so no <=16-line window can
    // include both path and method: fail closed with an exclusion.
    let mut route = String::from(
        "use axum::{Router, routing::get};\nfn build() -> Router {\n    Router::new()\n        .route(\n            \"/api/long\",\n",
    );
    for n in 0..20 {
        route.push_str(&format!("            // filler line {n}\n"));
    }
    route.push_str(
        "            get(long_handler).post(long_handler),\n        )\n}\nasync fn long_handler() {}\n",
    );
    // Methods near the path, but filler lines before the closing paren
    // still push the complete declaration past the span cap.
    route.push_str(
        "\nfn build_other() -> Router {\n    Router::new().route(\n        \"/api/long2\",\n        get(long_handler),\n",
    );
    for n in 0..20 {
        route.push_str(&format!("        // trailing filler {n}\n"));
    }
    route.push_str("    )\n}\n");
    let (_dir, repo) = write_repo(&[("src/server.rs", &route)]);
    let discovery = discover(&repo, &[]);

    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/api/long" && route.path != "/api/long2")
    );
    for path in ["/api/long", "/api/long2"] {
        let exclusion = find_exclusion(&discovery, Method::Get, path);
        assert_eq!(exclusion.reason, REASON_OPERATION_SPAN_CAP);
    }
    let post_exclusion = find_exclusion(&discovery, Method::Post, "/api/long");
    assert_eq!(post_exclusion.reason, REASON_OPERATION_SPAN_CAP);
    // The unanchorable path+method window is indeed rejected by the gate.
    assert!(!operation_anchor_matches(
        "            \"/api/long2\",\n        get(long_handler),",
        "GET",
        "/api/long2"
    ));
}

#[test]
fn transport_classification_covers_http_sse_websocket_and_fallbacks() {
    let source = r#"use axum::response::sse::Sse;
use axum::extract::ws::WebSocketUpgrade;

fn build() -> Router {
    Router::new()
        .route("/api/events", get(sse_handler))
        .route("/api/events2", get(ndjson_handler))
        .route("/ws/live", get(ws_handler))
        .route("/ws/contextual", get(contextual_ws_handler))
        .route("/api/plain", get(plain_handler))
        .route("/api/ws-var", get(status_handler))
        .route("/api/inline-sse", get(|| async { Sse::new(stream()) }))
        .route(
            "/api/inline-ws",
            get(move |ws: WebSocketUpgrade| async move { ws.on_upgrade(|_| async {}) }),
        )
        .fallback(static_fallback)
}

async fn sse_handler() -> Sse<impl futures::Stream<Item = Result<Event, Infallible>>> {
    Sse::new(todo!())
}

async fn ndjson_handler() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"))], "")
}

async fn ws_handler(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(|_| async {})
}

async fn contextual_ws_handler(_: axum::extract::ws::Message) {}

async fn plain_handler() -> Json<Value> {
    // Sse<...> and WebSocketUpgrade in comments do not classify.
    Json(json!({}))
}

async fn status_handler(ws: String) -> Json<Value> {
    let _ = ws;
    Json(json!({}))
}

async fn static_fallback() -> Response {
    todo!()
}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);

    let sse = find_route(&discovery, Method::Get, "/api/events");
    assert_eq!(sse.transport, Transport::Sse);
    assert!(
        sse.handler_citation
            .snippet
            .contains("async fn sse_handler(")
    );
    assert_citation_matches(&repo, &sse.handler_citation);

    let ndjson = find_route(&discovery, Method::Get, "/api/events2");
    assert_eq!(ndjson.transport, Transport::Sse);
    assert!(
        ndjson
            .handler_citation
            .snippet
            .contains("async fn ndjson_handler(")
    );

    let ws = find_route(&discovery, Method::Get, "/ws/live");
    assert_eq!(ws.transport, Transport::Websocket);
    assert!(ws.handler_citation.snippet.contains("async fn ws_handler("));

    let contextual_ws = find_route(&discovery, Method::Get, "/ws/contextual");
    assert_eq!(contextual_ws.transport, Transport::Websocket);

    let plain = find_route(&discovery, Method::Get, "/api/plain");
    assert_eq!(plain.transport, Transport::Http);
    assert!(
        plain
            .handler_citation
            .snippet
            .contains("async fn plain_handler(")
    );

    // A bare `ws` parameter/local is not a WebSocket signal.
    let ws_var = find_route(&discovery, Method::Get, "/api/ws-var");
    assert_eq!(ws_var.transport, Transport::Http);
    assert!(
        ws_var
            .handler_citation
            .snippet
            .contains("async fn status_handler(")
    );

    let inline_sse = find_route(&discovery, Method::Get, "/api/inline-sse");
    assert_eq!(inline_sse.transport, Transport::Sse);
    assert_eq!(inline_sse.handler_citation, inline_sse.operation_citation);

    let inline_ws = find_route(&discovery, Method::Get, "/api/inline-ws");
    assert_eq!(inline_ws.transport, Transport::Websocket);

    let fallback = find_route(&discovery, Method::Get, FALLBACK_PATH);
    assert_eq!(fallback.transport, Transport::StaticFallback);
    assert!(
        fallback
            .operation_citation
            .snippet
            .contains(".fallback(static_fallback)")
    );
    assert!(
        fallback
            .handler_citation
            .snippet
            .contains("async fn static_fallback(")
    );
    assert_citation_matches(&repo, &fallback.operation_citation);
    assert_citation_matches(&repo, &fallback.handler_citation);
    assert_operation_citation_passes_gate(&repo, fallback);
}

#[test]
fn unsupported_route_forms_emit_exclusions_and_fallback_service_routes() {
    let source = r#"use axum::{Router, routing::{get, post}};
fn build() -> Router {
    let method_router = get(get_item).post(post_item);
    Router::new()
        .route("/api/ok", get(ok))
        .route("/api/service", serve_service())
        .route("/api/var", method_router)
        .route("/api/unknown", unknown_router)
        .route_service("/operator", ServeFile::new("operator.html"))
        .fallback_service(serve_dir())
}
async fn ok() {}
async fn get_item() {}
async fn post_item() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);

    assert_eq!(
        route_pairs(&discovery),
        vec![
            (Method::Get, FALLBACK_PATH.to_owned()),
            (Method::Get, "/api/ok".to_owned()),
        ]
    );

    let route_service = find_exclusion(&discovery, Method::Get, "/operator");
    assert_eq!(route_service.reason, REASON_ROUTE_SERVICE);

    let service_router = find_exclusion(&discovery, Method::Get, "/api/service");
    assert_eq!(service_router.reason, REASON_UNRESOLVED_METHOD_ROUTER);

    let unknown_router = find_exclusion(&discovery, Method::Get, "/api/unknown");
    assert_eq!(unknown_router.reason, REASON_UNRESOLVED_METHOD_ROUTER);

    let get_var = find_exclusion(&discovery, Method::Get, "/api/var");
    assert_eq!(get_var.reason, REASON_METHOD_ROUTER_VARIABLE);
    let post_var = find_exclusion(&discovery, Method::Post, "/api/var");
    assert_eq!(post_var.reason, REASON_METHOD_ROUTER_VARIABLE);

    let fallback = find_route(&discovery, Method::Get, FALLBACK_PATH);
    assert_eq!(fallback.transport, Transport::StaticFallback);
    assert!(
        fallback
            .operation_citation
            .snippet
            .contains(".fallback_service(serve_dir())")
    );
    assert_eq!(fallback.handler_citation, fallback.operation_citation);
    assert_citation_matches(&repo, &fallback.operation_citation);
    assert_operation_citation_passes_gate(&repo, fallback);
}

#[test]
fn merge_is_detected_and_merged_router_routes_are_not_double_counted() {
    let main_source = r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new()
        .route("/a", get(a))
        .fallback(fallback)
        .merge(other::router())
}
async fn a() {}
async fn fallback() {}
"#;
    let other_source = r#"use axum::{Router, routing::{get, post}};
pub fn router() -> Router {
    Router::new()
        .route("/a", get(a2))
        .route("/b", post(b))
        .merge(Router::new().route("/inline-merged", get(c)))
}
async fn a2() {}
async fn b() {}
async fn c() {}
"#;
    let (_dir, repo) = write_repo(&[("src/main.rs", main_source), ("src/other.rs", other_source)]);
    let discovery = discover(&repo, &[]);

    let pairs = route_pairs(&discovery);
    assert_eq!(
        pairs,
        vec![
            (Method::Get, FALLBACK_PATH.to_owned()),
            (Method::Get, "/a".to_owned()),
            (Method::Get, "/inline-merged".to_owned()),
            (Method::Post, "/b".to_owned()),
        ]
    );
    assert_eq!(
        discovery
            .routes
            .iter()
            .filter(|route| route.path == FALLBACK_PATH)
            .count(),
        1
    );

    // The duplicate /a route keeps the first deterministic file's claim.
    let a = find_route(&discovery, Method::Get, "/a");
    assert_eq!(a.operation_citation.file, "src/main.rs");
    let b = find_route(&discovery, Method::Post, "/b");
    assert_eq!(b.operation_citation.file, "src/other.rs");
    let inline = find_route(&discovery, Method::Get, "/inline-merged");
    assert_eq!(inline.operation_citation.file, "src/other.rs");
}

#[test]
fn includes_filter_globs_and_skip_target_and_hidden_dirs() {
    let source = r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route("/x", get(x)).fallback(fallback)
}
async fn x() {}
async fn fallback() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/api/routes.rs", source),
        ("src/web/routes.rs", source),
        ("target/generated/routes.rs", source),
        ("vendor/dep/src/routes.rs", source),
        ("node_modules/pkg/routes.rs", source),
        (".hidden/routes.rs", source),
        ("src/.hidden/routes.rs", source),
    ]);

    let all = discover(&repo, &[]);
    assert_eq!(
        route_pairs(&all),
        vec![
            (Method::Get, FALLBACK_PATH.to_owned()),
            (Method::Get, "/x".to_owned()),
        ]
    );
    // Only the two non-hidden source files outside target/vendor/
    // node_modules were scanned: their duplicate routes collapse by
    // canonical route key.
    assert_eq!(all.routes.len(), 2);

    let only_api = discover(&repo, &[GlobPattern::new("src/api/**")]);
    assert_eq!(
        route_pairs(&only_api),
        vec![
            (Method::Get, FALLBACK_PATH.to_owned()),
            (Method::Get, "/x".to_owned()),
        ]
    );
    assert_eq!(
        only_api.routes[0].operation_citation.file,
        "src/api/routes.rs"
    );
    assert_eq!(
        only_api.routes[1].operation_citation.file,
        "src/api/routes.rs"
    );

    let only_web = discover(&repo, &[GlobPattern::new("src/web/*.rs")]);
    assert_eq!(only_web.routes.len(), 2);
    assert!(
        only_web
            .routes
            .iter()
            .all(|route| route.operation_citation.file == "src/web/routes.rs")
    );

    let none = discover(&repo, &[GlobPattern::new("crates/**/*.rs")]);
    assert!(none.routes.is_empty());
}

#[test]
fn discover_reads_errors_cleanly() {
    let dir = tempdir().expect("tempdir");
    let missing = dir.path().join("does-not-exist");
    let err = RustAxumAdapter
        .discover(&missing, &[])
        .expect_err("missing repo must fail cleanly");
    assert!(err.to_string().contains("rust-axum"));
    assert!(err.to_string().contains("failed to read directory"));
}
