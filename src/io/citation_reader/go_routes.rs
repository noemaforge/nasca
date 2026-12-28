use super::*;

use crate::core::path_template::normalize_path_template;
use crate::io::go_lex::{lex_go, skip_go_literal_at};

/// Byte index after the `)` matching `(` at `open_idx` in Go source, skipping
/// comments and string/rune literals.
pub(super) fn go_matching_paren(text: &str, open_idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx) != Some(&b'(') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
            _ => {}
        }
        if let Some(after) = skip_go_literal_at(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

// ---------------------------------------------------------------------------
// Go lexical helpers and net/http / chi operation anchors
// ---------------------------------------------------------------------------

/// Comment-stripped span text for Go anchor checks, with continuation lines of
/// multi-line raw strings blanked (over-masking is deliberate and fail-closed).
pub(super) fn go_anchor_text(full_text: &str, start: u32, end: u32) -> String {
    let lexed = lex_go(full_text);
    let raw_lines: Vec<&str> = lexed.no_comments.split('\n').collect();
    let first = (start as usize).saturating_sub(1);
    let last = (end as usize).min(raw_lines.len());
    if first >= last {
        return String::new();
    }
    let mut line_starts = Vec::with_capacity(raw_lines.len());
    let mut offset = 0usize;
    for line in &raw_lines {
        line_starts.push(offset);
        offset += line.len() + 1;
    }
    let continuation_lines: Vec<bool> = (first..last)
        .map(|line_idx| {
            let line_start = *line_starts.get(line_idx).unwrap_or(&usize::MAX);
            lexed
                .strings
                .iter()
                .any(|span| span.content_start < line_start && line_start <= span.content_end)
        })
        .collect();
    let mut lines: Vec<&str> = raw_lines[first..last]
        .iter()
        .map(|line| line.trim_end_matches('\r').trim_end())
        .collect();
    for (idx, continuation) in continuation_lines.iter().enumerate() {
        if *continuation && idx < lines.len() {
            lines[idx] = "";
        }
    }
    lines.join("\n")
}

/// Top-level comma-separated argument ranges of a Go call.
pub(super) fn go_call_arg_ranges(
    text: &str,
    open_idx: usize,
    close_idx: usize,
) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut start = open_idx + 1;
    let mut i = open_idx + 1;
    while i < close_idx {
        if let Some(after) = skip_go_literal_at(text, i) {
            i = after.max(i + 1);
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                ranges.push((start, i));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((start, close_idx));
    ranges
}

pub(super) fn trim_go_range(text: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let mut s = start.min(bytes.len());
    let mut e = end.min(bytes.len());
    while s < e && bytes[s].is_ascii_whitespace() {
        s += 1;
    }
    while e > s && bytes[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    (s, e)
}

/// Parse a net/http pattern argument into `(method, path)`.
///
/// Go 1.22 patterns are `"METHOD /path"` or `"/path"`; the method is optional
/// and a pattern without one matches every method. A pattern that names a host
/// (`"example.com/x"`) is returned with no method and a non-`/` path so the
/// caller can exclude it.
pub(super) fn go_pattern_method_and_path(pattern: &str) -> (Option<&str>, &str) {
    let trimmed = pattern.trim();
    if trimmed.starts_with('/') {
        return (None, trimmed);
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let first = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("").trim();
    if is_known_http_method(first) && rest.starts_with('/') {
        (Some(first), rest)
    } else {
        (None, trimmed)
    }
}

pub(super) fn is_known_http_method(token: &str) -> bool {
    matches!(
        token.to_ascii_uppercase().as_str(),
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS" | "CONNECT" | "TRACE"
    )
}

/// Whether a declared Go route path anchors the expected (possibly
/// mount-prefixed) operation path.
pub(super) fn go_path_matches(expected: &str, declared: &str) -> bool {
    let expected_trimmed = trim_trailing_slash(expected);
    let declared_trimmed = trim_trailing_slash(declared);
    if expected_trimmed == declared_trimmed {
        return true;
    }
    if declared == "/" || declared.is_empty() {
        return expected.ends_with('/') || expected_trimmed.is_empty();
    }
    if declared.starts_with('/') && expected_trimmed.ends_with(declared_trimmed) {
        return true;
    }
    let expected_norm = normalize_path_template(expected).path;
    let declared_norm = normalize_path_template(declared).path;
    expected_norm == declared_norm
        || (!declared_norm.is_empty() && expected_norm.ends_with(&declared_norm))
}

/// Whether `text` (comment-stripped) contains a net/http or chi route
/// registration for the expected method and path.
///
/// Recognized registrations, each checked as one balanced call so a path from
/// one call can never combine with a method from another:
///
/// - `mux.HandleFunc("GET /x", h)`, `mux.Handle("GET /x", h)` (method optional
///   in the pattern; a method-less pattern matches every method);
/// - `http.HandleFunc("/x", h)` and `http.Handle("/x", h)`;
/// - chi `r.Get("/x", h)` / `r.Post` / ... / `r.Options`, `r.Handle("/x", h)`,
///   `r.HandleFunc`, and `r.Method("GET", "/x", h)`.
///
/// `r.Route`, `r.Mount`, and `r.Group` are prefix declarations, not operations;
/// an inner registration anchors the full mounted path by suffix.
pub(super) fn go_operation_anchor_matches(text: &str, method: &str, path: &str) -> bool {
    if method.is_empty() || path.is_empty() {
        return false;
    }
    let lexed = lex_go(text);
    let spans: Vec<StringSpan> = lexed
        .strings
        .iter()
        .map(|span| StringSpan {
            content_start: span.content_start,
            content_end: span.content_end,
            quote: span.quote,
        })
        .collect();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'.' || occurrence_in_string(&spans, i, i + 1) {
            i += 1;
            continue;
        }
        let name_start = skip_go_ws(text, i + 1);
        if name_start >= bytes.len() || !is_go_ident_start(bytes[name_start]) {
            i += 1;
            continue;
        }
        let mut name_end = name_start + 1;
        while name_end < bytes.len() && is_go_ident_byte(bytes[name_end]) {
            name_end += 1;
        }
        let name = &text[name_start..name_end];
        let open = skip_go_ws(text, name_end);
        if bytes.get(open) != Some(&b'(') {
            i = name_end;
            continue;
        }
        let Some(close) = go_matching_paren(text, open) else {
            i = name_end;
            continue;
        };
        if go_registration_matches(text, name, open, close, method, path) {
            return true;
        }
        // Prefix declarations (Route/Mount/Group) contain the registrations
        // they scope, so keep scanning inside their arguments.
        i = if matches!(
            name.to_ascii_lowercase().as_str(),
            "route" | "mount" | "group"
        ) {
            open + 1
        } else {
            close + 1
        };
    }
    false
}

pub(super) fn skip_go_ws(text: &str, mut idx: usize) -> usize {
    let bytes = text.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

pub(super) fn is_go_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

pub(super) fn is_go_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Check one `.Name(...)` Go call against the expected operation.
pub(super) fn go_registration_matches(
    text: &str,
    name: &str,
    open: usize,
    close: usize,
    method: &str,
    path: &str,
) -> bool {
    let lower = name.to_ascii_lowercase();
    let chi_method = matches!(
        lower.as_str(),
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "connect" | "trace"
    );
    let args = go_call_arg_ranges(text, open, close);
    if chi_method {
        let Some((start, end)) = args.first().copied() else {
            return false;
        };
        let (start, end) = trim_go_range(text, start, end);
        return lower.eq_ignore_ascii_case(method)
            && go_pattern_argument_matches(text, start, end, path);
    }
    match lower.as_str() {
        "handle" | "handlefunc" => {
            let Some((start, end)) = args.first().copied() else {
                return false;
            };
            let (start, end) = trim_go_range(text, start, end);
            if let Some((pattern, after)) = string_literal_at(text, start, AnchorLanguage::Go)
                && after == end
            {
                let (declared_method, declared_path) = go_pattern_method_and_path(pattern);
                let method_matches =
                    declared_method.is_none_or(|declared| declared.eq_ignore_ascii_case(method));
                return method_matches && go_path_matches(path, declared_path);
            }
            // A constant concatenation: the full pattern must be consistent
            // with the claimed operation (method prefix included).
            let full = format!("{} {}", method.to_ascii_uppercase(), path);
            go_pattern_argument_matches(text, start, end, &full)
        }
        "method" | "methodfunc" => {
            if args.len() < 2 {
                return false;
            }
            let (m_start, m_end) = trim_go_range(text, args[0].0, args[0].1);
            let (p_start, p_end) = trim_go_range(text, args[1].0, args[1].1);
            let Some((declared_method, m_after)) =
                string_literal_at(text, m_start, AnchorLanguage::Go)
            else {
                return false;
            };
            m_after == m_end
                && declared_method.eq_ignore_ascii_case(method)
                && go_pattern_argument_matches(text, p_start, p_end, path)
        }
        _ => false,
    }
}

/// One operand of a Go string-concatenation pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GoPatternSegment<'a> {
    /// A string literal chunk visible in the source.
    Literal(&'a str),
    /// An identifier/selector operand (a constant whose value is not in the
    /// citation snippet).
    Wildcard,
}

/// Split a Go pattern argument into concatenation segments. `None` (fail
/// closed) when an operand is neither a string literal nor a plain
/// identifier/selector chain such as `pathSignInCode` or `pkg.Route`.
pub(super) fn go_pattern_segments<'a>(
    text: &'a str,
    start: usize,
    end: usize,
) -> Option<Vec<GoPatternSegment<'a>>> {
    let mut segments = Vec::new();
    let mut depth = 0usize;
    let mut item = start;
    let bytes = text.as_bytes();
    let mut i = start;
    while i <= end {
        let split =
            i == end || (depth == 0 && bytes[i] == b'+' && !occurrence_in_string_spans(text, i));
        if split {
            let (s, e) = trim_go_range(text, item, i);
            if s >= e {
                return None;
            }
            if let Some((literal, after)) = string_literal_at(text, s, AnchorLanguage::Go)
                && after == e
            {
                segments.push(GoPatternSegment::Literal(literal));
            } else if is_go_const_operand(text, s, e) {
                segments.push(GoPatternSegment::Wildcard);
            } else {
                return None;
            }
            item = i + 1;
        } else {
            match bytes[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        i += 1;
    }
    Some(segments)
}

/// `ident` or `ident.ident` (no call, no indexing): a constant operand.
pub(super) fn is_go_const_operand(text: &str, start: usize, end: usize) -> bool {
    let bytes = text.as_bytes();
    let mut i = start;
    loop {
        if i >= end || !is_go_ident_start(bytes[i]) {
            return false;
        }
        while i < end && is_go_ident_byte(bytes[i]) {
            i += 1;
        }
        if i == end {
            return true;
        }
        if bytes[i] != b'.' {
            return false;
        }
        i += 1;
    }
}

/// A `+` at `idx` inside a string literal does not split the expression.
pub(super) fn occurrence_in_string_spans(text: &str, idx: usize) -> bool {
    let spans = find_string_spans(text, AnchorLanguage::Go);
    spans
        .iter()
        .any(|span| idx >= span.content_start && idx < span.content_end)
}

/// Whether a pattern argument (literal or constant-concatenation) is
/// consistent with `expected`: literal chunks must appear in order with the
/// first anchored at the start (unless preceded by a wildcard) and the last
/// at the end; wildcards stand for constants not visible in the snippet.
pub(super) fn go_pattern_argument_matches(
    text: &str,
    start: usize,
    end: usize,
    expected: &str,
) -> bool {
    if let Some((declared, after)) = string_literal_at(text, start, AnchorLanguage::Go)
        && after == end
    {
        return go_path_matches(expected, declared);
    }
    let Some(segments) = go_pattern_segments(text, start, end) else {
        return false;
    };
    go_segments_match(&segments, expected)
}

pub(super) fn go_segments_match(segments: &[GoPatternSegment<'_>], expected: &str) -> bool {
    let mut pos = 0usize;
    let mut wildcard_since_literal = false;
    let mut last_was_wildcard = false;
    let method_end = go_expected_method_end(expected);
    for (index, segment) in segments.iter().enumerate() {
        let last = index + 1 == segments.len();
        match segment {
            GoPatternSegment::Wildcard => {
                wildcard_since_literal = true;
                last_was_wildcard = true;
            }
            GoPatternSegment::Literal(literal) => {
                last_was_wildcard = false;
                if literal.is_empty() {
                    continue;
                }
                if expected[pos..].starts_with(literal) {
                    pos += literal.len();
                } else if wildcard_since_literal {
                    // A gap is only justified by a preceding opaque operand.
                    let Some(at) = find_go_literal(expected, literal, pos) else {
                        return false;
                    };
                    pos = at + literal.len();
                } else if pos == 0
                    && !starts_with_http_method(literal)
                    && let Some(method_end) = method_end
                    && expected[method_end..].starts_with(literal)
                {
                    // Method-prefixed `Handle` form: the pattern is method-less
                    // but the operation carries `METHOD /path`.
                    pos = method_end + literal.len();
                } else {
                    return false;
                }
                wildcard_since_literal = false;
                if last && pos != expected.len() {
                    return false;
                }
            }
        }
    }
    last_was_wildcard || pos == expected.len()
}

/// Offset just past a leading HTTP method token in `expected` (`GET /x` -> 4).
pub(super) fn go_expected_method_end(expected: &str) -> Option<usize> {
    let token_end = expected.find(char::is_whitespace)?;
    if !is_known_http_method(&expected[..token_end]) {
        return None;
    }
    Some(skip_go_ws(expected, token_end))
}

/// Whether a literal chunk itself starts with an HTTP method token.
pub(super) fn starts_with_http_method(text: &str) -> bool {
    let trimmed = text.trim_start();
    let Some(token_end) = trimmed.find(char::is_whitespace) else {
        return false;
    };
    is_known_http_method(&trimmed[..token_end])
}

/// First occurrence of `literal` at or after `from`, with a path boundary.
pub(super) fn find_go_literal(expected: &str, literal: &str, from: usize) -> Option<usize> {
    let bytes = expected.as_bytes();
    let mut search = from;
    while let Some(rel) = expected[search..].find(literal) {
        let at = search + rel;
        let boundary = at == 0 || literal.starts_with('/') || bytes[at - 1] == b'/';
        if boundary {
            return Some(at);
        }
        search = at + 1;
    }
    None
}
