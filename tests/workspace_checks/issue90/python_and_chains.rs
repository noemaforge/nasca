//! End-to-end tests for issue #90: reachable-only schema discovery.

use nasca::app::{App, TaskPayload};
use nasca::io::store::TaskStatus;

use super::rust_and_cli::*;

const PYTHON_TUPLE_SOURCE: &str = r#"from typing import Tuple, TypedDict

from homeassistant.components.http import HomeAssistantView


class Grand(TypedDict):
    value: str


class Leaf(TypedDict):
    value: str


class Pair(TypedDict):
    pair: tuple[Grand, Leaf]
    pair2: Tuple[Leaf, Grand]


class Unused(TypedDict):
    value: str


class PairView(HomeAssistantView):
    url = "/api/pair"
    name = "api:pair"

    async def get(self, request) -> Pair:
        return self.json({"ok": True})
"#;

#[test]
fn python_tuple_annotations_collect_all_element_refs() {
    let (_dir, repo) =
        write_repo(&[("homeassistant/components/api/views.py", PYTHON_TUPLE_SOURCE)]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.schemas_discovered, 4);
    assert_eq!(summary.schemas_reachable, 3);
    assert_eq!(summary.schemas_parked, 1);
    let store = app.store().expect("store");
    let pair = store
        .get_task("schema:Pair")
        .expect("get")
        .expect("pair row");
    let TaskPayload::Schema(payload) =
        TaskPayload::from_json(pair.payload_json.as_deref().expect("payload")).expect("parse")
    else {
        panic!("expected schema payload");
    };
    assert!(
        payload.source_spans.property_metadata["pair"]
            .type_refs
            .contains(&"Grand".to_owned())
    );
    assert!(
        payload.source_spans.property_metadata["pair"]
            .type_refs
            .contains(&"Leaf".to_owned())
    );
    assert!(
        payload.source_spans.property_metadata["pair2"]
            .type_refs
            .contains(&"Leaf".to_owned())
    );
    for name in ["Pair", "Grand", "Leaf"] {
        assert_eq!(
            store
                .get_task(&format!("schema:{name}"))
                .expect("get")
                .expect("row")
                .status,
            TaskStatus::Pending,
            "{name}"
        );
    }
    assert_eq!(
        store
            .get_task("schema:Unused")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Excluded
    );
}

const PYTHON_DEFAULTS_FORWARD_SOURCE: &str = r#"from typing import TypedDict

from homeassistant.components.http import HomeAssistantView


class RunSummary(TypedDict):
    id: str


class Limit(TypedDict):
    size: int


class Unused(TypedDict):
    value: str


class ApiStatusView(HomeAssistantView):
    url = "/api/status"
    name = "api:status"

    async def get(self, request, limit: Limit = None) -> "RunSummary":
        return self.json({"ok": True})
"#;

#[test]
fn python_handler_annotations_handle_defaults_and_quoted_forward_refs() {
    let (_dir, repo) = write_repo(&[(
        "homeassistant/components/api/views.py",
        PYTHON_DEFAULTS_FORWARD_SOURCE,
    )]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 2, "{summary:?}");
    assert_eq!(summary.schemas_parked, 1);
    assert!(!summary.schema_fallback_all, "{summary:?}");
    assert!(summary.unknown_seed_routes.is_empty(), "{summary:?}");
    let store = app.store().expect("store");
    for name in ["RunSummary", "Limit"] {
        assert_eq!(
            store
                .get_task(&format!("schema:{name}"))
                .expect("get")
                .expect("row")
                .status,
            TaskStatus::Pending,
            "{name}"
        );
    }
    assert_eq!(
        store
            .get_task("schema:Unused")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Excluded
    );
}

#[test]
fn rust_impl_handler_delegating_to_resolved_helper_preserves_parking_and_unresolved_still_falls_back()
 {
    let source = r#"use serde::Serialize;
#[derive(Serialize)]
pub struct Foo { pub value: String }
#[derive(Serialize)]
pub struct Unused { pub value: String }
"#;
    let ok_routes = r#"use axum::{Router, routing::get, Json, response::IntoResponse};
pub fn build() -> Router {
    Router::new().route("/h", get(h))
}
async fn h() -> impl IntoResponse {
    ok().await
}
async fn ok() -> impl IntoResponse {
    Json(Foo { value: String::new() })
}
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", source),
        ("src/server.rs", ok_routes),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all, "{summary:?}");
    assert!(summary.unknown_seed_routes.is_empty(), "{summary:?}");
    assert_eq!(summary.schemas_reachable, 1, "{summary:?}");
    assert_eq!(summary.schemas_parked, 1, "{summary:?}");
    assert_eq!(
        app.store()
            .expect("store")
            .get_task("schema:Foo")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Pending
    );
    assert_eq!(
        app.store()
            .expect("store")
            .get_task("schema:Unused")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Excluded
    );

    let bad_routes = r#"use axum::{Router, routing::get, response::IntoResponse};
pub fn build() -> Router {
    Router::new().route("/h", get(h))
}
async fn h() -> impl IntoResponse {
    bad().await
}
"#;
    let (_dir2, repo2) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", source),
        ("src/server.rs", bad_routes),
    ]);
    let mut bad_app = App::init(&repo2).expect("init workspace");
    let bad_summary = bad_app.discover(&[]).expect("discover");
    assert!(bad_summary.schema_fallback_all, "{bad_summary:?}");
    assert_eq!(bad_summary.schemas_parked, 0);
    assert_eq!(bad_summary.schemas_reachable, 2);
    assert_eq!(bad_summary.unknown_seed_routes, vec!["route:GET /h"]);
}

#[test]
fn rust_response_builder_inspects_serializer_struct_seeds_and_fails_open_on_unresolved() {
    let source = r#"use serde::Serialize;
#[derive(Serialize)]
pub struct Foo { pub value: String }
#[derive(Serialize)]
pub struct Unused { pub value: String }
"#;
    let seeded_routes = r#"use axum::{Router, routing::get, response::Response, http::StatusCode};
pub fn build() -> Router {
    Router::new().route("/built", get(handler))
}
async fn handler() -> Response {
    let body = serde_json::to_string(&Foo { value: "x".into() }).unwrap();
    Response::builder()
        .status(StatusCode::OK)
        .body(body.into())
        .unwrap()
}
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", source),
        ("src/server.rs", seeded_routes),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all, "{summary:?}");
    assert!(summary.unknown_seed_routes.is_empty(), "{summary:?}");
    assert_eq!(summary.schemas_reachable, 1, "{summary:?}");
    assert_eq!(summary.schemas_parked, 1, "{summary:?}");
    assert_eq!(
        app.store()
            .expect("store")
            .get_task("schema:Foo")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Pending
    );
    assert_eq!(
        app.store()
            .expect("store")
            .get_task("schema:Unused")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Excluded
    );

    let unresolved_routes = r#"use axum::{Router, routing::get, response::Response, http::StatusCode};
pub fn build() -> Router {
    Router::new().route("/built", get(handler))
}
async fn handler() -> Response {
    let body = serde_json::to_string(&make_unknown()).unwrap();
    Response::builder()
        .status(StatusCode::OK)
        .body(body.into())
        .unwrap()
}
"#;
    let (_dir2, repo2) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", source),
        ("src/server.rs", unresolved_routes),
    ]);
    let mut bad_app = App::init(&repo2).expect("init workspace");
    let bad_summary = bad_app.discover(&[]).expect("discover");
    assert!(bad_summary.schema_fallback_all, "{bad_summary:?}");
    assert_eq!(bad_summary.schemas_parked, 0);
    assert_eq!(bad_summary.schemas_reachable, 2);
    assert_eq!(bad_summary.unknown_seed_routes, vec!["route:GET /built"]);
}

#[test]
fn rust_two_level_helper_chain_never_silently_parks_route_schemas() {
    let source = r#"use serde::Serialize;
#[derive(Serialize)]
pub struct Foo { pub value: String }
#[derive(Serialize)]
pub struct Unused { pub value: String }
"#;
    let nested_routes = r#"use axum::{Router, routing::get, Json, response::IntoResponse};
pub fn build() -> Router {
    Router::new().route("/nested", get(h))
}
async fn h() -> impl IntoResponse {
    ok().await
}
async fn ok() -> impl IntoResponse {
    let x = inner();
    Json(x)
}
fn inner() -> Foo { Foo { value: String::new() } }
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", source),
        ("src/server.rs", nested_routes),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    let foo_status = app
        .store()
        .expect("store")
        .get_task("schema:Foo")
        .expect("get")
        .expect("row")
        .status;
    assert!(
        summary.schema_fallback_all || foo_status == TaskStatus::Pending,
        "Foo must be pending or the route must fail open: {summary:?}"
    );
    assert_ne!(foo_status, TaskStatus::Excluded, "{summary:?}");
    if summary.schema_fallback_all {
        assert_eq!(summary.schemas_parked, 0);
        assert_eq!(summary.unknown_seed_routes, vec!["route:GET /nested"]);
    }

    let tail_routes = r#"use axum::{Router, routing::get, Json, response::IntoResponse};
pub fn build() -> Router {
    Router::new().route("/tail", get(h))
}
async fn h() -> impl IntoResponse {
    ok().await
}
async fn ok() -> impl IntoResponse {
    inner().await
}
async fn inner() -> Json<Foo> { Json(Foo { value: String::new() }) }
"#;
    let (_dir2, repo2) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", source),
        ("src/server.rs", tail_routes),
    ]);
    let mut tail_app = App::init(&repo2).expect("init workspace");
    let tail_summary = tail_app.discover(&[]).expect("discover");
    let foo_status = tail_app
        .store()
        .expect("store")
        .get_task("schema:Foo")
        .expect("get")
        .expect("row")
        .status;
    assert!(
        tail_summary.schema_fallback_all || foo_status == TaskStatus::Pending,
        "Foo must be pending or the route must fail open: {tail_summary:?}"
    );
    assert_ne!(foo_status, TaskStatus::Excluded, "{tail_summary:?}");
    if tail_summary.schema_fallback_all {
        assert_eq!(tail_summary.schemas_parked, 0);
        assert_eq!(tail_summary.unknown_seed_routes, vec!["route:GET /tail"]);
    }
}
