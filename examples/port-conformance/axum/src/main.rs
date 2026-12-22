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
    let response_headers = serde_json::json!({"X-Request-Id": node.id.to_string()});
    let mut headers = HeaderMap::new();
    for (name, value) in response_headers.as_object().into_iter().flatten() {
        let header_name = HeaderName::from_bytes(name.as_bytes()).expect("valid header name");
        let header_value = value.to_str().unwrap_or_default().parse().expect("valid header value");
        headers.insert(header_name, header_value);
    }
    (StatusCode::CREATED, headers, Json(node))
}

fn require_bearer(headers: &HeaderMap) -> Result<(), StatusCode> {
    let authorization = headers.get("authorization");
    if authorization
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("Bearer "))
    {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn get_node(Path(id): Path<Uuid>, headers: HeaderMap) -> Result<Json<Node>, (StatusCode, Json<Error>)> {
    require_bearer(&headers)?;
    if id.is_nil() {
        return Err((StatusCode::NOT_FOUND, Json(Error { detail: "missing".into() })));
    }
    Ok(Json(Node { id, label: "root".into(), children: vec![] }))
}
