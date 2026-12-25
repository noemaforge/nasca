//! Status-code consistency check (issue #101): documented responses versus
//! the handler's explicit return markers.
//!
//! # Evidence
//!
//! The handler body is read from the cited source file (App does the I/O; the
//! pure helpers here take the source text). [`handler_body`] extracts a
//! bounded body window from the handler citation:
//!
//! - Rust/JavaScript: from the first `{` at or after the handler line to its
//!   balanced closing brace (string literals are skipped, at most 400 lines).
//! - Python: from the `def` line to the first following non-blank line with
//!   less-or-equal indentation.
//!
//! When the window cannot be determined confidently the check is skipped.
//! [`handler_status_evidence`] then collects, from the comment-stripped body:
//!
//! - explicit status symbols from the detected adapters' rule tables
//!   (`StatusCode::NOT_FOUND`, `HTTPStatus.CONFLICT`, ...);
//! - explicit numeric statuses in value position after a `status` token
//!   (`res.status(404)`, `status_code=204`, `web.Response(status=503)`) or
//!   after `from_u16(` (`StatusCode::from_u16(422)`);
//! - implicit `200` markers (`Json(`, `res.json(`, `self.json(`, ...).
//!
//! Text inside string literals is blanked first, so `text='invalid status
//! 500'` or `'Json('` never counts as evidence.
//!
//! # Reported cases
//!
//! - An explicit handler status the draft does not document (exactly, via an
//!   `NXX` range, or via `default`) is a finding: [`Confidence::Error`] when
//!   the witness is in return position (`return`, a match arm, `Err(...)`,
//!   `res.status(...)`, `raise ...`), [`Confidence::Review`] otherwise (for
//!   example a comparison such as `if status == StatusCode::NOT_FOUND`).
//! - A documented exact `2xx` status the handler never returns is a
//!   [`Confidence::Review`] finding. `4xx`/`5xx` are never reported this way:
//!   extractors, guards, and error middleware can produce them outside the
//!   handler body. Redirects are likewise not reported.
//! - An `NXX`/`default` key that hides exact handler codes which are not also
//!   documented exactly is a [`Confidence::Review`] finding.
//! - A response with no schema, no media type, no headers, and no description
//!   (except `204`, `304`, and `1XX`) is a [`Confidence::Review`] finding when
//!   the handler shows a body for that status: an implicit-OK marker for
//!   `200`, or a body marker (`Json`, an implicit-OK marker) on the status's
//!   own return line.
//!
//! Error statuses the handler body never mentions are not invented, and a
//! handler whose return type hides its statuses (`Result<_, AppError>` with an
//! `IntoResponse` error) yields no explicit evidence, so nothing is reported.

use std::collections::{BTreeMap, BTreeSet};

use crate::adapters::CombinedAnchorRules;
use crate::core::fragment::{Citation, RouteFragment};
use crate::io::citation_reader::{AnchorLanguage, implicit_ok_marker_applies, strip_comments_in};
use crate::io::pointer::{append_token, route_fragment_pointer};

use super::{Confidence, SemanticCheckKind, SemanticFinding};

/// Maximum handler body lines inspected.
pub const MAX_HANDLER_BODY_LINES: usize = 400;

/// Explicit and implicit status evidence read from one handler body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusEvidence {
    /// Explicit status codes with the trimmed source line that carries each.
    pub explicit: BTreeMap<u16, String>,
    /// Trimmed source lines carrying implicit-`200` markers.
    pub implicit_200: Vec<String>,
    /// Explicit codes whose witness line is in return position (so a missing
    /// documentation finding is mechanical rather than interpretive).
    pub explicit_return: BTreeSet<u16>,
    /// Explicit codes whose *masked* witness line carries a body marker
    /// (`Json`, an implicit-OK marker).
    pub explicit_with_body: BTreeSet<u16>,
}

impl StatusEvidence {
    /// Whether no status evidence was found at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.explicit.is_empty() && self.implicit_200.is_empty()
    }

    /// Whether `code` is explicitly returned.
    #[must_use]
    pub fn has_explicit(&self, code: u16) -> bool {
        self.explicit.contains_key(&code)
    }
}

/// Extract the handler body text from `source`, or `None` when the window
/// cannot be determined confidently.
#[must_use]
pub fn handler_body(source: &str, handler: &Citation, language: AnchorLanguage) -> Option<String> {
    let lines: Vec<&str> = source.lines().collect();
    let start = handler.start_line.saturating_sub(1) as usize;
    if start >= lines.len() {
        return None;
    }
    match language {
        AnchorLanguage::Python | AnchorLanguage::Other(_) => python_body(&lines, start),
        AnchorLanguage::Rust | AnchorLanguage::JavaScript | AnchorLanguage::Go => {
            braced_body(&lines, start, language)
        }
    }
}

/// Python: from the `def` line's code to the first non-blank line with
/// less-or-equal indentation.
fn python_body(lines: &[&str], start: usize) -> Option<String> {
    let search_end = lines.len().min(start + 5);
    let def_index = (start..search_end).find(|index| {
        let line = lines[*index];
        line.contains("def ") || line.trim_start().starts_with("def ")
    })?;
    let def_line = lines[def_index];
    let indent = def_line.len() - def_line.trim_start().len();
    let mut body = String::new();
    if let Some(colon) = def_line.find(':') {
        let rest = def_line[colon + 1..].trim();
        if !rest.is_empty() {
            body.push_str(rest);
            body.push('\n');
        }
    }
    for line in lines
        .iter()
        .skip(def_index + 1)
        .take(MAX_HANDLER_BODY_LINES)
    {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            body.push('\n');
            continue;
        }
        let line_indent = line.len() - line.trim_start().len();
        if line_indent <= indent && !trimmed.starts_with(')') && !trimmed.starts_with(']') {
            break;
        }
        body.push_str(line);
        body.push('\n');
    }
    if body.trim().is_empty() {
        return None;
    }
    Some(body)
}

/// Rust/JavaScript: from the first `{` at or after `start` to its balanced
/// closing brace, skipping string and Rust char literals.
fn braced_body(lines: &[&str], start: usize, language: AnchorLanguage) -> Option<String> {
    let search_end = lines.len().min(start + 10);
    let mut opened = false;
    let mut depth = 0usize;
    let mut body = String::new();
    for line in lines.iter().skip(start).take(MAX_HANDLER_BODY_LINES) {
        let bytes = line.as_bytes();
        let mut index = 0usize;
        while index < bytes.len() {
            match bytes[index] {
                b'"' => index = skip_quoted(bytes, index, b'"'),
                b'\'' if language == AnchorLanguage::Rust => {
                    // A char literal closes within a few bytes; a lifetime
                    // (`'a`) does not, so only skip real char literals.
                    if let Some(close) = char_literal_end(bytes, index) {
                        index = close;
                    } else {
                        index += 1;
                    }
                }
                b'\'' | b'`' if language == AnchorLanguage::JavaScript => {
                    index = skip_quoted(bytes, index, bytes[index]);
                }
                b'`' if language == AnchorLanguage::Go => {
                    index = skip_quoted(bytes, index, b'`');
                }
                b'\'' if language == AnchorLanguage::Go => {
                    // Go rune literal: an escape or one character, then `'`.
                    index = skip_quoted(bytes, index, b'\'');
                }
                b'{' => {
                    depth += 1;
                    opened = true;
                    index += 1;
                }
                b'}' if opened => {
                    depth = depth.saturating_sub(1);
                    index += 1;
                }
                _ => index += 1,
            }
        }
        body.push_str(line);
        body.push('\n');
        if opened && depth == 0 {
            return Some(body);
        }
        if !opened && body.lines().count() >= search_end.saturating_sub(start) {
            return None;
        }
    }
    // Never closed within the bound: do not pretend the body is complete.
    None
}

/// Index just past the quoted literal opening at `open`.
fn skip_quoted(bytes: &[u8], open: usize, quote: u8) -> usize {
    let mut index = open + 1;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index += 2;
            continue;
        }
        if bytes[index] == quote {
            return index + 1;
        }
        index += 1;
    }
    bytes.len()
}

/// Index just past a Rust char literal opening at `open`, or `None` when the
/// quote starts a lifetime instead.
fn char_literal_end(bytes: &[u8], open: usize) -> Option<usize> {
    let mut index = open + 1;
    if index >= bytes.len() {
        return None;
    }
    if bytes[index] == b'\\' {
        index += 2;
    } else {
        // Multi-byte chars are fine: skip to the closing quote.
        index += 1;
    }
    (index < bytes.len() && bytes[index] == b'\'').then_some(index + 1)
}

/// Blank string-literal contents so status tokens inside strings are not
/// mistaken for code. Single quotes delimit strings in Python and JavaScript;
/// Rust char literals, raw strings, and multi-line strings (Python triple
/// quotes) are left as is (documented conservative limits).
fn mask_strings(line: &str, language: AnchorLanguage) -> String {
    let bytes = line.as_bytes();
    let mut masked = bytes.to_vec();
    if let AnchorLanguage::Other(family) = language {
        for span in crate::core::lexical::string_spans(family, line) {
            masked[span.content_start..span.content_end].fill(b' ');
        }
        return String::from_utf8_lossy(&masked).into_owned();
    }
    let mut index = 0usize;
    while index < bytes.len() {
        let quote = bytes[index];
        let starts_string = quote == b'"'
            || (matches!(
                language,
                AnchorLanguage::Python | AnchorLanguage::JavaScript
            ) && quote == b'\'')
            || (language == AnchorLanguage::JavaScript && quote == b'`')
            || (language == AnchorLanguage::Go && matches!(quote, b'`' | b'\''));
        if !starts_string {
            index += 1;
            continue;
        }
        let end = skip_quoted(bytes, index, quote);
        for byte in &mut masked[index..end.min(bytes.len())] {
            *byte = b' ';
        }
        index = end;
    }
    String::from_utf8_lossy(&masked).into_owned()
}

/// Collect status evidence from a comment-stripped handler body.
#[must_use]
pub fn handler_status_evidence(
    body: &str,
    language: AnchorLanguage,
    rules: &CombinedAnchorRules,
) -> StatusEvidence {
    let stripped = strip_comments_in(body, language);
    // String contents are blanked so a marker or symbol inside a message is
    // never mistaken for code; the original line is kept for the detail.
    let lines: Vec<(&str, String)> = stripped
        .lines()
        .map(|line| (line, mask_strings(line, language)))
        .collect();
    let mut evidence = StatusEvidence::default();
    let carries_body = |masked: &str| {
        masked.contains("Json")
            || rules.implicit_ok_markers().iter().any(|marker| {
                implicit_ok_marker_applies(marker, language) && masked.contains(marker)
            })
    };
    for code in 100..=599u16 {
        let symbols = rules.status_symbols(code);
        if symbols.is_empty() {
            continue;
        }
        if let Some((original, masked)) = lines
            .iter()
            .find(|(_, masked)| symbols.iter().any(|symbol| masked.contains(symbol)))
        {
            evidence
                .explicit
                .entry(code)
                .or_insert_with(|| bounded_line(original));
            if is_return_position(masked) {
                evidence.explicit_return.insert(code);
            }
            if carries_body(masked) {
                evidence.explicit_with_body.insert(code);
            }
        }
    }
    for (original, masked) in &lines {
        for (code, _) in numeric_statuses(masked) {
            evidence
                .explicit
                .entry(code)
                .or_insert_with(|| bounded_line(original));
            if is_return_position(masked) {
                evidence.explicit_return.insert(code);
            }
            if carries_body(masked) {
                evidence.explicit_with_body.insert(code);
            }
        }
    }
    for marker in rules.implicit_ok_markers() {
        if !implicit_ok_marker_applies(marker, language) {
            continue;
        }
        if let Some((original, _)) = lines.iter().find(|(_, masked)| masked.contains(marker)) {
            evidence.implicit_200.push(bounded_line(original));
        }
    }
    evidence.implicit_200.sort();
    evidence.implicit_200.dedup();
    evidence
}

/// Whether a masked witness line is in return position. Conservative: a
/// comparison or a local binding is not.
fn is_return_position(masked: &str) -> bool {
    let trimmed = masked.trim_start();
    trimmed.contains("return")
        || trimmed.contains("=>")
        || trimmed.starts_with("Ok(")
        || trimmed.starts_with("Err(")
        || trimmed.starts_with("Json(")
        || trimmed.starts_with("res.")
        || trimmed.starts_with("response.")
        || trimmed.starts_with("self.")
        || trimmed.starts_with("raise ")
        || trimmed.starts_with("http.")
        || trimmed.starts_with("(StatusCode")
}

/// Explicit numeric statuses in value position, in source order.
///
/// A `status` token only counts when the value follows it directly as
/// `status(...)`, `status=...`, `status: ...`, `status_code(...)`, or
/// `status_code = ...`; `status_timeout_ms = 500` and `status_code[404]` are
/// not collected as statuses.
/// `from_u16(...)` is also accepted (`StatusCode::from_u16(422)`).
fn numeric_statuses(masked: &str) -> Vec<(u16, usize)> {
    let mut codes = Vec::new();
    for (offset, _) in masked.match_indices("status") {
        let before_ok = offset == 0 || !is_ident_byte(masked.as_bytes()[offset - 1]);
        if !before_ok {
            continue;
        }
        let mut rest = &masked[offset + "status".len()..];
        if let Some(after) = rest.strip_prefix("_code") {
            rest = after;
        }
        let rest = rest.trim_start();
        let Some(after) = rest.strip_prefix(['(', '=', ':']) else {
            continue;
        };
        if let Some(code) = leading_status_number(after.trim_start()) {
            codes.push((code, offset));
        }
    }
    for (offset, _) in masked.match_indices("from_u16(") {
        let rest = &masked[offset + "from_u16(".len()..];
        if let Some(code) = leading_status_number(rest.trim_start()) {
            codes.push((code, offset));
        }
    }
    codes.sort_by_key(|(_, offset)| *offset);
    codes
}

const fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Standalone 3-digit 100..=599 number at the very start of `text`.
fn leading_status_number(text: &str) -> Option<u16> {
    let bytes = text.as_bytes();
    if bytes.len() < 3 || !bytes[..3].iter().all(u8::is_ascii_digit) {
        return None;
    }
    if bytes.get(3).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let value: u16 = text[..3].parse().ok()?;
    (100..=599).contains(&value).then_some(value)
}

fn bounded_line(line: &str) -> String {
    const LIMIT: usize = 120;
    let trimmed = line.trim();
    if trimmed.chars().count() <= LIMIT {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(LIMIT).collect();
    out.push('…');
    out
}

/// Derive status-code findings for one route fragment from handler evidence.
#[must_use]
pub fn derive_status_findings(
    route: &RouteFragment,
    evidence: &StatusEvidence,
) -> Vec<SemanticFinding> {
    let base = route_fragment_pointer(route);
    let responses_pointer = append_token(&base, "responses");
    let task_id = route.task_id.clone();
    let target_key = route.target_key();
    let mut findings = Vec::new();

    let drafted_covers = |code: u16| {
        route.responses.contains_key(&code.to_string())
            || route.responses.contains_key(&format!("{}XX", code / 100))
            || route.responses.contains_key("default")
    };

    // Explicit handler statuses the draft does not document.
    for (code, line) in &evidence.explicit {
        if drafted_covers(*code) {
            continue;
        }
        let confidence = if evidence.explicit_return.contains(code) {
            Confidence::Error
        } else {
            Confidence::Review
        };
        let mut finding = SemanticFinding::new(
            SemanticCheckKind::StatusCodeMismatch,
            confidence,
            &task_id,
            &target_key,
            append_token(&responses_pointer, &code.to_string()),
            "statusCode",
            format!("handler mentions status {code} ({line}) but the draft does not document it"),
        );
        finding.expected = Some(code.to_string());
        finding.observed = Some("not documented".to_owned());
        findings.push(finding);
    }

    // Documented 2xx statuses the handler never returns.
    if !evidence.is_empty() {
        for status in route.responses.keys() {
            let Some(code) = exact_status(status) else {
                continue;
            };
            if !(200..=299).contains(&code) {
                continue;
            }
            if evidence.has_explicit(code) || (code == 200 && !evidence.implicit_200.is_empty()) {
                continue;
            }
            let mut finding = SemanticFinding::new(
                SemanticCheckKind::StatusCodeMismatch,
                Confidence::Review,
                &task_id,
                &target_key,
                append_token(&responses_pointer, status),
                "statusCode",
                format!(
                    "draft documents status {code} but the handler has no explicit return \
                     marker for it (explicit: {:?})",
                    evidence.explicit.keys().collect::<Vec<_>>()
                ),
            );
            finding.expected = Some("not returned by the handler".to_owned());
            finding.observed = Some(code.to_string());
            findings.push(finding);
        }
    }

    // Range/default keys that hide exact handler codes.
    for status in route.responses.keys() {
        let range = match status.as_str() {
            "default" => None,
            other => {
                let bytes = other.as_bytes();
                if bytes.len() == 3
                    && bytes[0].is_ascii_digit()
                    && bytes[1] == b'X'
                    && bytes[2] == b'X'
                {
                    Some(u16::from(bytes[0] - b'0') * 100)
                } else {
                    continue;
                }
            }
        };
        let mut hidden: Vec<u16> = Vec::new();
        for code in evidence.explicit.keys().copied() {
            let in_range = range.is_none_or(|start| code >= start && code < start + 100);
            if !in_range {
                continue;
            }
            if route.responses.contains_key(&code.to_string()) {
                continue;
            }
            hidden.push(code);
        }
        if hidden.is_empty() {
            continue;
        }
        let mut finding = SemanticFinding::new(
            SemanticCheckKind::StatusCodeMismatch,
            Confidence::Review,
            &task_id,
            &target_key,
            append_token(&responses_pointer, status),
            "statusCode",
            format!(
                "status {status} hides exact handler status(es) {hidden:?}; document them \
                 exactly as well"
            ),
        );
        finding.expected = Some(format!("{hidden:?}"));
        finding.observed = Some(status.clone());
        findings.push(finding);
    }

    // A status with neither a schema nor a content note, when the handler
    // demonstrably produces a body for it. Error statuses are only reported
    // when their own return line carries a body marker: a bare
    // `StatusCode::NOT_FOUND` (guard, extractor, or middleware) is not a
    // missing schema.
    for (status, response) in &route.responses {
        if status_is_contentless(status)
            || response.content_type.is_some()
            || response.schema_ref.is_some()
            || !response.properties.is_empty()
            || !response.headers.is_empty()
            || response.description.is_some()
            || !status_has_body_evidence(status, evidence)
        {
            continue;
        }
        let mut finding = SemanticFinding::new(
            SemanticCheckKind::StatusCodeMismatch,
            Confidence::Review,
            &task_id,
            &target_key,
            append_token(&responses_pointer, status),
            "statusCode",
            format!(
                "status {status} is documented with no schema, media type, headers, or \
                 content note"
            ),
        );
        finding.expected = Some("a schema or a content note".to_owned());
        finding.observed = Some("empty response".to_owned());
        findings.push(finding);
    }

    findings
}

/// Whether the handler evidence shows a body for this documented status:
/// an implicit-OK marker for `200`, or a body marker on the status's own
/// return line otherwise (read from the masked source, so a marker inside a
/// string never counts).
fn status_has_body_evidence(status: &str, evidence: &StatusEvidence) -> bool {
    let Some(code) = exact_status(status) else {
        return false;
    };
    if code == 200 {
        return !evidence.implicit_200.is_empty();
    }
    evidence.explicit_with_body.contains(&code)
}

fn exact_status(status: &str) -> Option<u16> {
    if status.len() != 3 || !status.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    status
        .parse()
        .ok()
        .filter(|code| (100..=599).contains(code))
}

/// Statuses that legitimately carry no body.
fn status_is_contentless(status: &str) -> bool {
    matches!(status, "204" | "304") || exact_status(status).is_some_and(|code| code < 200)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::AdapterRegistry;
    use crate::core::discovery::{Method, Transport};
    use crate::core::fragment::ResponseDraft;

    fn citation(file: &str, start: u32, end: u32, snippet: &str) -> Citation {
        Citation {
            file: file.to_owned(),
            start_line: start,
            end_line: end,
            snippet: snippet.to_owned(),
        }
    }

    fn rules() -> CombinedAnchorRules {
        AdapterRegistry::with_builtin_adapters().anchor_rules()
    }

    fn response(content_type: Option<&str>, schema_ref: Option<&str>) -> ResponseDraft {
        ResponseDraft {
            content_type: content_type.map(str::to_owned),
            schema_ref: schema_ref.map(str::to_owned),
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation("src/server.rs", 2, 2, "Ok(Json(x))"),
            description: None,
        }
    }

    fn route(responses: &[(&str, ResponseDraft)]) -> RouteFragment {
        RouteFragment {
            task_id: "route:GET /api/runs".to_owned(),
            method: Method::Get,
            operation_id: None,
            path: "/api/runs".to_owned(),
            transport: Transport::Http,
            operation_citation: citation("src/server.rs", 1, 1, ".route(\"/api/runs\", get(h))"),
            handler_citation: citation("src/server.rs", 3, 3, "async fn h() -> Json<String> {"),
            summary: None,
            description: None,
            security: None,
            parameters: Vec::new(),
            request_body: None,
            responses: responses
                .iter()
                .map(|(status, response)| ((*status).to_owned(), response.clone()))
                .collect(),
        }
    }

    #[test]
    fn rust_body_window_stops_at_balanced_brace() {
        let source = "fn other() {\n}\nasync fn h() -> Json<String> {\n    if x {\n        return Json(StatusCode::NOT_FOUND);\n    }\n    Json(s)\n}\nfn later() {\n    StatusCode::IM_A_TEAPOT\n}\n";
        let handler = citation("src/server.rs", 3, 3, "async fn h() -> Json<String> {");
        let body = handler_body(source, &handler, AnchorLanguage::Rust).expect("body");
        assert!(body.contains("NOT_FOUND"));
        assert!(!body.contains("TEAPOT"));
    }

    #[test]
    fn python_body_window_stops_at_dedent() {
        let source = "class V:\n    async def get(self, request):\n        if x:\n            return self.json_message('no', status_code=404)\n        return self.json({'ok': True})\n\n    async def other(self):\n        return self.json_message('x', status_code=500)\n";
        let handler = citation("src/view.py", 2, 2, "async def get(self, request):");
        let body = handler_body(source, &handler, AnchorLanguage::Python).expect("body");
        assert!(body.contains("404"));
        assert!(!body.contains("500"));
    }

    #[test]
    fn unclosed_rust_body_is_skipped() {
        let source = "async fn h() {\n    if x {\n";
        let handler = citation("src/server.rs", 1, 1, "async fn h() {");
        assert!(handler_body(source, &handler, AnchorLanguage::Rust).is_none());
    }

    #[test]
    fn evidence_collects_symbols_numbers_and_implicit_ok() {
        let body = r#"
    if missing {
        return (StatusCode::NOT_FOUND, Json(err));
    }
    let code = 202;
    res.status(204).end();
    Json(ok)
"#;
        let evidence = handler_status_evidence(body, AnchorLanguage::Rust, &rules());
        assert!(evidence.has_explicit(404));
        assert!(evidence.has_explicit(204));
        assert!(!evidence.implicit_200.is_empty());
    }

    #[test]
    fn markers_inside_strings_are_not_status_evidence() {
        let body = "let message = \"Json( or StatusCode::NOT_FOUND\";\n";
        let evidence = handler_status_evidence(body, AnchorLanguage::Rust, &rules());
        assert!(evidence.is_empty(), "{evidence:?}");
    }

    #[test]
    fn char_literals_do_not_unbalance_the_body_window() {
        let source = "fn h(c: char) -> Json<String> {\n    let brace = '{';\n    if c == '}' {\n        return Json(StatusCode::NOT_FOUND.to_string());\n    }\n    Json(brace.to_string())\n}\nfn later() {\n    let _ = StatusCode::IM_A_TEAPOT;\n}\n";
        let handler = citation("src/server.rs", 1, 1, "fn h(c: char) -> Json<String> {");
        let body = handler_body(source, &handler, AnchorLanguage::Rust).expect("body");
        assert!(body.contains("NOT_FOUND"));
        assert!(!body.contains("TEAPOT"));
    }

    #[test]
    fn unrelated_numbers_are_not_statuses() {
        let body = "let page_size = 2000;\nlet id = 42;\n";
        let evidence = handler_status_evidence(body, AnchorLanguage::Rust, &rules());
        assert!(evidence.is_empty(), "{evidence:?}");
    }

    #[test]
    fn missing_explicit_handler_status_is_flagged() {
        let route = route(&[("200", response(Some("application/json"), Some("Ok")))]);
        let evidence = StatusEvidence {
            explicit: BTreeMap::from([(404, "StatusCode::NOT_FOUND".to_owned())]),
            explicit_return: BTreeSet::from([404]),
            ..StatusEvidence::default()
        };
        let findings = derive_status_findings(&route, &evidence);
        let missing = findings
            .iter()
            .find(|finding| finding.expected.as_deref() == Some("404"))
            .expect("missing 404 finding");
        assert_eq!(missing.kind, SemanticCheckKind::StatusCodeMismatch);
        assert_eq!(missing.confidence, Confidence::Error);
        assert_eq!(missing.pointer, "/paths/GET ~1api~1runs/responses/404");
        // The handler never returns the documented 200, so that is reported
        // too (review confidence).
        assert!(
            findings
                .iter()
                .any(|finding| finding.observed.as_deref() == Some("200"))
        );
    }

    #[test]
    fn non_return_status_witness_is_review_not_error() {
        let route = route(&[("200", response(Some("application/json"), Some("Ok")))]);
        let evidence = StatusEvidence {
            explicit: BTreeMap::from([(404, "if status == StatusCode::NOT_FOUND".to_owned())]),
            ..StatusEvidence::default()
        };
        let findings = derive_status_findings(&route, &evidence);
        let finding = findings
            .iter()
            .find(|finding| finding.expected.as_deref() == Some("404"))
            .expect("404 finding");
        assert_eq!(finding.confidence, Confidence::Review);
    }

    #[test]
    fn python_strings_are_masked_before_status_scanning() {
        let body =
            "        raise web.HTTPBadRequest(text='invalid status 500')\n        note = 'Json('\n";
        let evidence = handler_status_evidence(body, AnchorLanguage::Python, &rules());
        assert!(!evidence.has_explicit(500), "{evidence:?}");
        assert!(evidence.implicit_200.is_empty(), "{evidence:?}");
    }

    #[test]
    fn status_numbers_need_value_position() {
        let body = "let status_timeout_ms = 500;\nlet status: u16 = 501;\nlet status = 503;\nlet code = StatusCode::from_u16(422);\n";
        let evidence = handler_status_evidence(body, AnchorLanguage::Rust, &rules());
        assert!(!evidence.has_explicit(500), "{evidence:?}");
        assert!(!evidence.has_explicit(501), "{evidence:?}");
        assert!(evidence.has_explicit(503), "{evidence:?}");
        assert!(evidence.has_explicit(422), "{evidence:?}");
    }

    #[test]
    fn body_marker_inside_a_string_does_not_count() {
        let evidence = handler_status_evidence(
            "return Err((StatusCode::NOT_FOUND, \"Json(\"));\n",
            AnchorLanguage::Rust,
            &rules(),
        );
        assert!(evidence.has_explicit(404));
        assert!(!evidence.explicit_with_body.contains(&404), "{evidence:?}");
    }

    #[test]
    fn python_return_marker_does_not_leak_into_rust_or_javascript() {
        // A Rust/JS `return` statement is not implicit-200 body evidence, even
        // though the FastAPI adapter declares the Python `return ` marker.
        for (language, body) in [
            (
                AnchorLanguage::Rust,
                "return Err((StatusCode::NOT_FOUND, \"x\"));\n",
            ),
            (
                AnchorLanguage::JavaScript,
                "return res.status(404).send('x');\n",
            ),
        ] {
            let evidence = handler_status_evidence(body, language, &rules());
            assert!(
                evidence.implicit_200.is_empty(),
                "{language:?}: {evidence:?}"
            );
        }
        let python = handler_status_evidence("    return item\n", AnchorLanguage::Python, &rules());
        assert_eq!(python.implicit_200.len(), 1, "{python:?}");
    }

    #[test]
    fn default_or_range_covers_missing_status() {
        for status in ["default", "4XX"] {
            let route = route(&[
                ("200", response(Some("application/json"), Some("Ok"))),
                (status, response(None, None)),
            ]);
            let evidence = StatusEvidence {
                explicit: BTreeMap::from([(404, "StatusCode::NOT_FOUND".to_owned())]),
                implicit_200: Vec::new(),
                ..StatusEvidence::default()
            };
            let findings = derive_status_findings(&route, &evidence);
            assert!(
                !findings
                    .iter()
                    .any(|finding| finding.expected.as_deref() == Some("404")),
                "{status}: {findings:?}"
            );
        }
    }

    #[test]
    fn documented_2xx_without_handler_marker_is_review() {
        let route = route(&[("201", response(Some("application/json"), Some("Created")))]);
        let evidence = StatusEvidence {
            explicit: BTreeMap::new(),
            implicit_200: vec!["Json(ok)".to_owned()],
            ..StatusEvidence::default()
        };
        let findings = derive_status_findings(&route, &evidence);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].confidence, Confidence::Review);
        assert_eq!(findings[0].observed.as_deref(), Some("201"));
    }

    #[test]
    fn documented_error_status_without_handler_marker_is_not_flagged() {
        let route = route(&[("503", response(Some("application/json"), None))]);
        let evidence = StatusEvidence {
            explicit: BTreeMap::new(),
            implicit_200: vec!["Json(ok)".to_owned()],
            ..StatusEvidence::default()
        };
        assert!(derive_status_findings(&route, &evidence).is_empty());
    }

    #[test]
    fn range_hiding_exact_code_is_review() {
        let route = route(&[("2XX", response(None, Some("Ok")))]);
        let evidence = StatusEvidence {
            explicit: BTreeMap::from([(201, "StatusCode::CREATED".to_owned())]),
            implicit_200: Vec::new(),
            ..StatusEvidence::default()
        };
        let findings = derive_status_findings(&route, &evidence);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].observed.as_deref(), Some("2XX"));
        assert!(findings[0].detail.contains("201"));
    }

    #[test]
    fn exact_documented_code_is_not_hidden_by_range() {
        let route = route(&[
            ("2XX", response(None, Some("Ok"))),
            ("201", response(None, Some("Created"))),
        ]);
        let evidence = StatusEvidence {
            explicit: BTreeMap::from([(201, "StatusCode::CREATED".to_owned())]),
            implicit_200: Vec::new(),
            ..StatusEvidence::default()
        };
        assert!(derive_status_findings(&route, &evidence).is_empty());
    }

    #[test]
    fn empty_response_entry_is_flagged_but_204_is_not() {
        let route = route(&[("200", response(None, None)), ("204", response(None, None))]);
        let evidence = StatusEvidence {
            implicit_200: vec!["Json(ok)".to_owned()],
            ..StatusEvidence::default()
        };
        let findings = derive_status_findings(&route, &evidence);
        assert!(
            findings.iter().any(|finding| finding.pointer
                == "/paths/GET ~1api~1runs/responses/200"
                && finding.detail.contains("no schema")),
            "{findings:?}"
        );
        assert!(
            findings.iter().all(|finding| !(finding.pointer
                == "/paths/GET ~1api~1runs/responses/204"
                && finding.detail.contains("no schema"))),
            "204 is contentless by definition: {findings:?}"
        );

        // Without body evidence an empty status entry is not reported.
        assert!(derive_status_findings(&route, &StatusEvidence::default()).is_empty());
    }

    #[test]
    fn correct_draft_produces_no_finding() {
        let route = route(&[
            ("200", response(Some("application/json"), Some("Ok"))),
            ("404", response(Some("application/json"), Some("Error"))),
        ]);
        let evidence = StatusEvidence {
            explicit: BTreeMap::from([(404, "StatusCode::NOT_FOUND".to_owned())]),
            implicit_200: vec!["Json(ok)".to_owned()],
            ..StatusEvidence::default()
        };
        assert!(derive_status_findings(&route, &evidence).is_empty());
    }

    #[test]
    fn results_are_deterministic() {
        let route = route(&[("200", response(Some("application/json"), Some("Ok")))]);
        let evidence = StatusEvidence {
            explicit: BTreeMap::from([
                (404, "StatusCode::NOT_FOUND".to_owned()),
                (500, "StatusCode::INTERNAL_SERVER_ERROR".to_owned()),
            ]),
            implicit_200: Vec::new(),
            ..StatusEvidence::default()
        };
        let first = derive_status_findings(&route, &evidence);
        let second = derive_status_findings(&route, &evidence);
        assert_eq!(first, second);
        let codes: Vec<&str> = first
            .iter()
            .filter(|finding| finding.observed.as_deref() == Some("not documented"))
            .filter_map(|finding| finding.expected.as_deref())
            .collect();
        assert_eq!(codes, vec!["404", "500"]);
    }

    #[test]
    fn express_numeric_statuses_are_collected() {
        let body = "if (!user) {\n  return res.status(404).json({ error: 'missing' });\n}\nres.status(201).json(user);";
        let evidence = handler_status_evidence(body, AnchorLanguage::JavaScript, &rules());
        assert!(evidence.has_explicit(404));
        assert!(evidence.has_explicit(201));
    }

    #[test]
    fn python_http_status_symbols_are_collected() {
        let body = "        if not found:\n            return web.Response(status=HTTPStatus.NOT_FOUND)\n        return self.json({'ok': True})\n";
        let evidence = handler_status_evidence(body, AnchorLanguage::Python, &rules());
        assert!(evidence.has_explicit(404));
        assert!(!evidence.implicit_200.is_empty());
    }
}
