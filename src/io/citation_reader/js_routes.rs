use super::*;

use crate::io::js_lex::JsLexTracker;

// ---------------------------------------------------------------------------
// JavaScript / TypeScript lexical helpers and Express operation anchors
// ---------------------------------------------------------------------------

pub(super) fn is_js_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

pub(super) fn is_js_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// Closing `"` of a JavaScript double-quoted literal; unescaped newlines fail
/// closed (`None`), backslash-newline line continuations are honored.
pub(super) fn closing_js_double_quote(text: &str, content_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            b'\n' => return None,
            b'"' => return Some(j),
            _ => j += 1,
        }
    }
    None
}

/// Scan a JavaScript template literal starting at the opening backtick,
/// returning `(content_end, after_end, dynamic)` where `dynamic` is true when
/// an unescaped `${` interpolation was seen. Unterminated templates extend to
/// the end of the text (fail closed).
pub(super) fn scan_js_template_inner(text: &str, start: usize) -> (usize, usize, bool) {
    let bytes = text.as_bytes();
    let mut i = start;
    let mut dynamic = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 < bytes.len() {
                    i += 2;
                } else {
                    i = bytes.len();
                }
            }
            b'`' => return (i, i + 1, dynamic),
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                dynamic = true;
                i = skip_js_template_expr(text, i + 2);
            }
            _ => i += 1,
        }
    }
    (bytes.len(), bytes.len(), dynamic)
}

pub(super) fn scan_js_template_span(text: &str, backtick_idx: usize) -> (usize, usize) {
    let (content_end, after_end, _) = scan_js_template_inner(text, backtick_idx + 1);
    (content_end, after_end)
}

/// Skip a `${ ... }` template expression starting just after `{`; returns the
/// index after the matching `}` (or end of text fail-closed).
pub(super) fn skip_js_template_expr(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 1usize;
    let mut tracker = JsLexTracker::new();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => {
                if let Some(close) = closing_js_single_quote(text, i + 1) {
                    tracker.on_literal();
                    i = close + 1;
                } else {
                    tracker.on_operator();
                    i += 1;
                }
            }
            b'"' => {
                if let Some(close) = closing_js_double_quote(text, i + 1) {
                    tracker.on_literal();
                    i = close + 1;
                } else {
                    tracker.on_operator();
                    i += 1;
                }
            }
            b'`' => {
                let (_, after_end) = scan_js_template_span(text, i);
                tracker.on_literal();
                i = after_end.max(i + 1);
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b'/' if tracker.regex_allowed() => {
                if let Some(after_end) = scan_js_regex_literal(text, i) {
                    tracker.on_literal();
                    i = after_end;
                } else {
                    i = tracker.consume_token(text, i);
                }
            }
            b'{' => {
                depth += 1;
                i = tracker.consume_token(text, i);
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return i;
                }
                tracker.on_close_brace();
            }
            _ => i = tracker.consume_token(text, i),
        }
    }
    bytes.len()
}

/// Consume a recognizable JavaScript regex literal starting at `/`, returning
/// the index after its closing `/flags`, or `None` if it is not closed on the
/// same line (fail closed).
pub(super) fn scan_js_regex_literal(text: &str, slash_idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(slash_idx) != Some(&b'/') {
        return None;
    }
    let mut i = slash_idx + 1;
    let mut in_class = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() || bytes[i + 1] == b'\n' {
                    return None;
                }
                i += 2;
            }
            b'\n' | b'\r' => return None,
            b'[' if !in_class => {
                in_class = true;
                i += 1;
            }
            b']' if in_class => {
                in_class = false;
                i += 1;
            }
            b'/' if !in_class => {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                return Some(i);
            }
            _ => i += 1,
        }
    }
    None
}

/// Parse a JavaScript string/template literal at `idx`, returning
/// `(content, after_end)`. Template literals with `${}` interpolation return
/// `None` (dynamic, not a static path); unterminated literals return `None`.
pub(super) fn js_string_literal_at(text: &str, idx: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    match bytes.get(idx)? {
        b'"' => {
            let close = closing_js_double_quote(text, idx + 1)?;
            Some((&text[idx + 1..close], close + 1))
        }
        b'\'' => {
            let close = closing_js_single_quote(text, idx + 1)?;
            Some((&text[idx + 1..close], close + 1))
        }
        b'`' => {
            let (content_end, after_end, dynamic) = scan_js_template_inner(text, idx + 1);
            if dynamic || content_end >= bytes.len() || after_end <= content_end {
                return None;
            }
            Some((&text[idx + 1..content_end], after_end))
        }
        _ => None,
    }
}

/// Skip a JS string or template literal at `idx`, returning the index after
/// it (unterminated backticks consume the rest fail-closed). Regex literals
/// are handled by callers with a [`JsLexTracker`] because `/` may also be a
/// division operator.
pub(super) fn js_skip_literal_at(text: &str, idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    match bytes.get(idx)? {
        b'"' => closing_js_double_quote(text, idx + 1).map(|close| close + 1),
        b'\'' => closing_js_single_quote(text, idx + 1).map(|close| close + 1),
        b'`' => {
            let (_, after_end) = scan_js_template_span(text, idx);
            Some(after_end.max(idx + 1))
        }
        _ => None,
    }
}

/// Strip `//` and `/* ... */` comments from JavaScript source outside string,
/// template, and regex literals, replacing them with spaces and preserving
/// every byte offset and newline.
pub(super) fn js_strip_comments_preserve_len(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut tracker = JsLexTracker::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' | b'`' => {
                if let Some(after_end) = js_skip_literal_at(source, i) {
                    tracker.on_literal();
                    i = after_end.max(i + 1);
                } else {
                    tracker.on_operator();
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    if bytes[i] != b'\r' {
                        out[i] = b' ';
                    }
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                let end = if i + 1 < bytes.len() {
                    i + 2
                } else {
                    bytes.len()
                };
                for byte in &mut out[start..end] {
                    if *byte != b'\n' && *byte != b'\r' {
                        *byte = b' ';
                    }
                }
                i = end;
            }
            b'/' if tracker.regex_allowed() => {
                if let Some(after_end) = scan_js_regex_literal(source, i) {
                    tracker.on_literal();
                    i = after_end.max(i + 1);
                } else {
                    i = tracker.consume_token(source, i);
                }
            }
            _ => i = tracker.consume_token(source, i),
        }
    }
    String::from_utf8(out).expect("comment masking preserves UTF-8")
}

/// Byte index after the `)` matching `(` at `open_idx` for JS operation
/// declarations.
pub(super) fn js_matching_paren(text: &str, open_idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx) != Some(&b'(') {
        return None;
    }
    let mut tracker = JsLexTracker::new();
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' | b'`' => {
                if let Some(after) = js_skip_literal_at(text, i) {
                    tracker.on_literal();
                    i = after.max(i + 1);
                } else {
                    i = tracker.consume_token(text, i);
                }
                continue;
            }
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
            b'/' if tracker.regex_allowed() => {
                if let Some(after) = scan_js_regex_literal(text, i) {
                    tracker.on_literal();
                    i = after.max(i + 1);
                } else {
                    i = tracker.consume_token(text, i);
                }
                continue;
            }
            _ => {}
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
        i = tracker.consume_token(text, i);
    }
    None
}
pub(super) fn skip_js_ws(text: &str, mut idx: usize) -> usize {
    let bytes = text.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

/// Split the top-level comma-separated arguments of a JS call whose `(` is at
/// `open_idx` and matching `)` is at `close_idx`.
pub(super) fn js_call_arg_ranges(
    text: &str,
    open_idx: usize,
    close_idx: usize,
) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut start = open_idx + 1;
    let mut i = open_idx + 1;
    let mut tracker = JsLexTracker::new();
    tracker.on_open_paren();
    while i < close_idx {
        match bytes[i] {
            b'"' | b'\'' | b'`' => {
                if let Some(after) = js_skip_literal_at(text, i) {
                    tracker.on_literal();
                    i = after.max(i + 1);
                } else {
                    i = tracker.consume_token(text, i);
                }
                continue;
            }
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
            b'/' if tracker.regex_allowed() => {
                if let Some(after) = scan_js_regex_literal(text, i) {
                    tracker.on_literal();
                    i = after.max(i + 1);
                } else {
                    i = tracker.consume_token(text, i);
                }
                continue;
            }
            _ => {}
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
        i = tracker.consume_token(text, i);
    }
    ranges.push((start, close_idx));
    ranges
}
pub(super) fn trim_js_range(text: &str, start: usize, end: usize) -> (usize, usize) {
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

/// Whether a declared route path anchors the expected operation path. Exact
/// match wins; because Express mounts a router's local declaration under a
/// mount prefix, an expected path may also end with the declaration path on a
/// path-segment boundary (for example `/api/x` anchored by `.get('/x', ...)`).
/// A local root declaration `/` only anchors the root or a path with a
/// trailing slash.
pub(super) fn express_path_matches(expected: &str, declared: &str) -> bool {
    let expected_trimmed = if expected.len() > 1 {
        expected.trim_end_matches('/')
    } else {
        expected
    };
    let declared_trimmed = if declared.len() > 1 {
        declared.trim_end_matches('/')
    } else {
        declared
    };
    if expected_trimmed == declared_trimmed {
        return true;
    }
    if declared == "/" || declared.is_empty() {
        return expected.ends_with('/');
    }
    declared.starts_with('/') && expected_trimmed.ends_with(declared_trimmed)
}

pub(super) fn express_method_name_matches(declared: &str, expected: &str) -> bool {
    declared == "all" || declared.eq_ignore_ascii_case(expected)
}

/// Whether `text` (comment-stripped) contains an Express route declaration
/// with the expected method and path in the same call chain.
pub(super) fn express_operation_anchor_matches(text: &str, method: &str, path: &str) -> bool {
    if method.is_empty() || path.is_empty() {
        return false;
    }
    let spans = find_string_spans(text, AnchorLanguage::JavaScript);
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'.' || occurrence_in_string(&spans, i, i + 1) {
            i = next_char_boundary(text, i);
            continue;
        }
        let ident_start = skip_js_ws(text, i + 1);
        if ident_start >= bytes.len() || !is_js_ident_start(bytes[ident_start]) {
            i += 1;
            continue;
        }
        let mut ident_end = ident_start + 1;
        while ident_end < bytes.len() && is_js_ident_byte(bytes[ident_end]) {
            ident_end += 1;
        }
        let ident = &text[ident_start..ident_end];
        let open = skip_js_ws(text, ident_end);
        if bytes.get(open) != Some(&b'(') {
            i = ident_end;
            continue;
        }
        let close = js_matching_paren(text, open);
        let scan_end = close.unwrap_or(text.len());
        if matches!(
            ident,
            "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "all"
        ) {
            let args = js_call_arg_ranges(text, open, scan_end);
            if let Some((start, end)) = args.first().copied() {
                let (start, end) = trim_js_range(text, start, end);
                let terminator = skip_js_ws(text, end);
                let has_terminator = bytes
                    .get(terminator)
                    .is_some_and(|byte| matches!(*byte, b',' | b')'));
                if let Some((declared, after)) =
                    string_literal_at(text, start, AnchorLanguage::JavaScript)
                    && after == end
                    && (close.is_some() || has_terminator)
                    && express_method_name_matches(ident, method)
                    && express_path_matches(path, declared)
                {
                    return true;
                }
            }
            i = close.map_or(text.len(), |close| close + 1);
            continue;
        }
        let Some(close) = close else {
            i = ident_end;
            continue;
        };
        if ident == "route" {
            let args = js_call_arg_ranges(text, open, close);
            let route_path = args.first().copied().and_then(|(start, end)| {
                let (start, end) = trim_js_range(text, start, end);
                string_literal_at(text, start, AnchorLanguage::JavaScript)
                    .filter(|(_, after)| *after == end)
                    .map(|(declared, _)| declared)
            });
            let mut chain_end = close + 1;
            if let Some(declared) = route_path
                && express_path_matches(path, declared)
            {
                let mut k = skip_js_ws(text, close + 1);
                while bytes.get(k) == Some(&b'.') {
                    let m_start = skip_js_ws(text, k + 1);
                    if m_start >= bytes.len() || !is_js_ident_start(bytes[m_start]) {
                        break;
                    }
                    let mut m_end = m_start + 1;
                    while m_end < bytes.len() && is_js_ident_byte(bytes[m_end]) {
                        m_end += 1;
                    }
                    let m_name = &text[m_start..m_end];
                    let m_open = skip_js_ws(text, m_end);
                    if bytes.get(m_open) != Some(&b'(') {
                        break;
                    }
                    if matches!(
                        m_name,
                        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "all"
                    ) && express_method_name_matches(m_name, method)
                    {
                        return true;
                    }
                    let Some(m_close) = js_matching_paren(text, m_open) else {
                        break;
                    };
                    chain_end = m_close + 1;
                    k = skip_js_ws(text, m_close + 1);
                }
            }
            i = chain_end;
            continue;
        }
        i = close + 1;
    }
    false
}
