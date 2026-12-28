use std::error::Error as _;

use tempfile::tempdir;

use super::*;
use crate::core::citation::SourceKind;
use crate::core::evidence::ElementKind;

mod anchor_gates;
mod anchors_go;
mod anchors_identifiers;
mod anchors_operations;
mod anchors_python;
mod comment_stripping;
mod dependencies_and_cache;
mod files_and_ranges;
mod javascript;
mod masking_multiline;
mod masking_scope;

/// Four-line sample used by most range and snippet tests.
const SAMPLE: &str = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}\n";
fn repo_with_file(relative: &str, contents: &str) -> (tempfile::TempDir, CitationReader) {
    let dir = tempdir().expect("tempdir");
    let file = dir.path().join(relative);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(&file, contents).expect("write file");
    let reader = CitationReader::new(dir.path()).expect("new reader");
    (dir, reader)
}
fn cite(file: &str, start: u32, end: u32, snippet: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: start,
        end_line: end,
        snippet: snippet.to_owned(),
    }
}
fn all_true() -> CitationFacts {
    CitationFacts {
        file_exists: true,
        range_valid: true,
        span_within_cap: true,
        snippet_matches: true,
        anchor_matches: true,
    }
}
fn strip_rs(source: &str) -> String {
    strip_comments(source, true)
}
fn strip_py(source: &str) -> String {
    strip_comments(source, false)
}
fn axum_status_symbols(code: u16) -> &'static [&'static str] {
    match code {
        200 => &["StatusCode::OK"],
        201 => &["StatusCode::CREATED"],
        204 => &["StatusCode::NO_CONTENT"],
        400 => &["StatusCode::BAD_REQUEST"],
        401 => &["StatusCode::UNAUTHORIZED"],
        404 => &["StatusCode::NOT_FOUND"],
        422 => &["StatusCode::UNPROCESSABLE_ENTITY"],
        _ => &[],
    }
}
fn ha_status_symbols(code: u16) -> &'static [&'static str] {
    match code {
        200 => &["HTTPStatus.OK"],
        404 => &["HTTPStatus.NOT_FOUND"],
        422 => &["HTTPStatus.UNPROCESSABLE_ENTITY"],
        _ => &[],
    }
}
fn teapot_status_symbols(code: u16) -> &'static [&'static str] {
    match code {
        418 => &["StatusCode::IM_A_TEAPOT"],
        _ => &[],
    }
}
const AXUM_IMPLICIT_OK: &[&str] = &["Json(", "IntoResponse", "(StatusCode::OK"];
const HA_IMPLICIT_OK: &[&str] = &["self.json(", "self.json_message(", "web.Response("];
fn axum_rules() -> AnchorRules<'static> {
    static SYMBOLS: fn(u16) -> &'static [&'static str] = axum_status_symbols;
    AnchorRules::new(SYMBOLS, AXUM_IMPLICIT_OK)
}
fn ha_rules() -> AnchorRules<'static> {
    static SYMBOLS: fn(u16) -> &'static [&'static str] = ha_status_symbols;
    AnchorRules::new(SYMBOLS, HA_IMPLICIT_OK)
}
fn request(
    task_id: &str,
    kind: ElementKind,
    pointer: &str,
    citation: Citation,
    target: AnchorTarget,
) -> ElementRequest {
    request_with_source(
        task_id,
        kind,
        pointer,
        SourceKind::LlmDraft,
        citation,
        target,
    )
}
fn request_with_source(
    task_id: &str,
    kind: ElementKind,
    pointer: &str,
    source_kind: SourceKind,
    citation: Citation,
    target: AnchorTarget,
) -> ElementRequest {
    ElementRequest::new(task_id, kind, pointer, source_kind, citation, target)
}
fn go_status_symbols(code: u16) -> &'static [&'static str] {
    match code {
        200 => &["http.StatusOK"],
        201 => &["http.StatusCreated"],
        400 => &["http.StatusBadRequest"],
        404 => &["http.StatusNotFound"],
        _ => &[],
    }
}
const GO_IMPLICIT_OK: &[&str] = &["w.Write(", "json.NewEncoder("];
fn go_rules() -> AnchorRules<'static> {
    static SYMBOLS: fn(u16) -> &'static [&'static str] = go_status_symbols;
    AnchorRules::new(SYMBOLS, GO_IMPLICIT_OK)
}
