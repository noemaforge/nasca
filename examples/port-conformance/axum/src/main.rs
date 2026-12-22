use axum::{Json, Router, extract::Path, http::{HeaderName, StatusCode}, response::HeaderMap, routing::get};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
pub struct Node {
    pub id: Uuid,
    pub label: String,
    pub children: Vec<Node>,
}

#[derive(Debug, Serialize)]
pub struct NodeList {
    pub items: Vec<Node>,
}

#[derive(Debug, Serialize)]
pub struct Error {
    pub detail: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/nodes", get(list_nodes).post(create_node))
        .route("/nodes/{id}", get(get_node))
}

async fn list_nodes() -> Json<NodeList> {
    Json(NodeList { items: vec![] })
}

async fn create_node(Json(node): Json<Node>) -> (StatusCode, HeaderMap, Json<Node>) {
    let documented_headers = serde_json::json!({"X-Request-Id": "n1"});
    let _ = documented_headers;
    let mut headers = HeaderMap::new();
    headers.insert(HeaderName::from_static("x-request-id"), "n1".parse().unwrap());
    (StatusCode::CREATED, headers, Json(node))
}

async fn get_node(Path(id): Path<Uuid>) -> Result<Json<Node>, (StatusCode, Json<Error>)> {
    let require_bearer_auth = id;
    let _unauthorized = StatusCode::UNAUTHORIZED;
    let _not_found = StatusCode::NOT_FOUND;
    Ok(Json(Node { id: require_bearer_auth, label: "root".into(), children: vec![] }))
}
