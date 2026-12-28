use super::super::*;
use crate::core::evidence::ElementKind;
use crate::core::fragment::SourceKind;
use crate::io::citation_reader::{AnchorRules, AnchorTarget, CitationReader, ElementRequest};
use std::fs;
use tempfile::tempdir;

#[test]
fn status_symbols_and_implicit_ok_markers_match_the_axum_blueprint() {
    let adapter = RustAxumAdapter;
    for (code, symbol) in [
        (200, "StatusCode::OK"),
        (201, "StatusCode::CREATED"),
        (202, "StatusCode::ACCEPTED"),
        (204, "StatusCode::NO_CONTENT"),
        (301, "StatusCode::MOVED_PERMANENTLY"),
        (304, "StatusCode::NOT_MODIFIED"),
        (400, "StatusCode::BAD_REQUEST"),
        (401, "StatusCode::UNAUTHORIZED"),
        (402, "StatusCode::PAYMENT_REQUIRED"),
        (403, "StatusCode::FORBIDDEN"),
        (404, "StatusCode::NOT_FOUND"),
        (405, "StatusCode::METHOD_NOT_ALLOWED"),
        (408, "StatusCode::REQUEST_TIMEOUT"),
        (409, "StatusCode::CONFLICT"),
        (413, "StatusCode::PAYLOAD_TOO_LARGE"),
        (415, "StatusCode::UNSUPPORTED_MEDIA_TYPE"),
        (418, "StatusCode::IM_A_TEAPOT"),
        (422, "StatusCode::UNPROCESSABLE_ENTITY"),
        (429, "StatusCode::TOO_MANY_REQUESTS"),
        (500, "StatusCode::INTERNAL_SERVER_ERROR"),
        (501, "StatusCode::NOT_IMPLEMENTED"),
        (502, "StatusCode::BAD_GATEWAY"),
        (503, "StatusCode::SERVICE_UNAVAILABLE"),
        (504, "StatusCode::GATEWAY_TIMEOUT"),
    ] {
        assert_eq!(adapter.status_symbols(code), [symbol], "code {code}");
    }
    for code in [100u16, 203, 305, 407, 599] {
        assert!(adapter.status_symbols(code).is_empty(), "code {code}");
    }
    assert_eq!(
        adapter.implicit_ok_markers(),
        ["Json(", "map(Json)", "IntoResponse", "(StatusCode::OK"]
    );
}

#[test]
fn bare_json_constructor_in_map_anchors_only_implicit_200() {
    let adapter = RustAxumAdapter;
    let bound = crate::adapters::AdapterAnchorRules::new(&adapter);
    let rules = bound.rules();
    for text in ["lookup(&id).map(Json)", "result.map(Json)"] {
        assert!(crate::io::citation_reader::status_code_anchor_matches(
            text, 200, &rules
        ));
        assert!(!crate::io::citation_reader::status_code_anchor_matches(
            text, 201, &rules
        ));
    }
    assert!(!crate::io::citation_reader::status_code_anchor_matches(
        r#"let message = "lookup.map(Json)";"#,
        200,
        &rules,
    ));
}

#[test]
fn adapter_anchor_rules_accept_axum_status_symbols_and_ok_markers() {
    let dir = tempdir().expect("tempdir");
    fs::write(
        dir.path().join("server.rs"),
        "async fn missing() -> StatusCode {\n    StatusCode::NOT_FOUND\n}\nasync fn ok() -> Json<Value> {\n    Json(value)\n}\nasync fn mapped() -> Result<Json<Value>, String> {\n    lookup(&id).map(Json)\n}\n",
    )
    .expect("write server");
    let reader = CitationReader::new(dir.path()).expect("reader");
    let adapter = RustAxumAdapter;
    let bound = crate::adapters::AdapterAnchorRules::new(&adapter);

    let status_request = ElementRequest::new(
        "route:GET /missing",
        ElementKind::StatusCode,
        "/responses/404",
        SourceKind::LlmDraft,
        crate::io::citation_reader::Citation {
            file: "server.rs".to_owned(),
            start_line: 2,
            end_line: 2,
            snippet: "    StatusCode::NOT_FOUND".to_owned(),
        },
        AnchorTarget::status_code(404),
    );
    assert!(
        reader
            .verify_element_citation(&status_request, &bound.rules())
            .is_kept()
    );

    let ok_request = ElementRequest::new(
        "route:GET /ok",
        ElementKind::StatusCode,
        "/responses/200",
        SourceKind::LlmDraft,
        crate::io::citation_reader::Citation {
            file: "server.rs".to_owned(),
            start_line: 5,
            end_line: 5,
            snippet: "    Json(value)".to_owned(),
        },
        AnchorTarget::status_code(200),
    );
    assert!(
        reader
            .verify_element_citation(&ok_request, &bound.rules())
            .is_kept()
    );
    assert!(
        !reader
            .verify_element_citation(&ok_request, &AnchorRules::empty())
            .is_kept()
    );

    let mapped_request = ElementRequest::new(
        "route:GET /mapped",
        ElementKind::StatusCode,
        "/responses/200",
        SourceKind::LlmDraft,
        crate::io::citation_reader::Citation {
            file: "server.rs".to_owned(),
            start_line: 8,
            end_line: 8,
            snippet: "    lookup(&id).map(Json)".to_owned(),
        },
        AnchorTarget::status_code(200),
    );
    assert!(
        reader
            .verify_element_citation(&mapped_request, &bound.rules())
            .is_kept()
    );
    let non_ok_request = ElementRequest::new(
        "route:GET /mapped",
        ElementKind::StatusCode,
        "/responses/201",
        SourceKind::LlmDraft,
        crate::io::citation_reader::Citation {
            file: "server.rs".to_owned(),
            start_line: 8,
            end_line: 8,
            snippet: "    lookup(&id).map(Json)".to_owned(),
        },
        AnchorTarget::status_code(201),
    );
    assert!(
        !reader
            .verify_element_citation(&non_ok_request, &bound.rules())
            .is_kept()
    );
}
