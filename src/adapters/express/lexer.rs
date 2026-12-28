//! JavaScript and TypeScript lexical scanner and masked delimiter helpers.

use super::*;

// ---------------------------------------------------------------------------
// JavaScript lexical scanner
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum JsStringKind {
    Single,
    Double,
    TemplateStatic,
    TemplateDynamic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct JsString {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) content_start: usize,
    pub(super) content_end: usize,
    pub(super) kind: JsStringKind,
    /// Decoded literal value; `None` for dynamic templates or unterminated
    /// literals.
    pub(super) value: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct Lexed {
    /// Source with comments blanked (strings and regexes intact), same bytes.
    pub(super) no_comments: String,
    /// Source with comments, strings, templates, and regexes blanked (spaces
    /// and preserved newlines), same bytes.
    pub(super) masked: String,
    pub(super) strings: Vec<JsString>,
    pub(super) regexes: Vec<(usize, usize)>,
}

pub(super) fn is_js_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

pub(super) fn is_js_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

pub(super) fn blank_range(bytes: &mut [u8], start: usize, end: usize) {
    let len = bytes.len();
    for byte in &mut bytes[start.min(len)..end.min(len)] {
        if *byte != b'\n' && *byte != b'\r' {
            *byte = b' ';
        }
    }
}

pub(super) fn lex_js(source: &str) -> Lexed {
    let bytes = source.as_bytes();
    let mut masked = bytes.to_vec();
    let mut no_comments = bytes.to_vec();
    let mut strings = Vec::new();
    let mut regexes = Vec::new();
    let mut tracker = JsLexTracker::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let start = i;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                blank_range(&mut masked, start, i);
                blank_range(&mut no_comments, start, i);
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
                blank_range(&mut masked, start, end);
                blank_range(&mut no_comments, start, end);
                i = end;
            }
            quote @ (b'\'' | b'"') => {
                if let Some((close, _)) = scan_js_quote(source, i, quote) {
                    let content_start = i + 1;
                    let content_end = close;
                    let raw = &source[content_start..content_end];
                    strings.push(JsString {
                        start: i,
                        end: close + 1,
                        content_start,
                        content_end,
                        kind: if quote == b'\'' {
                            JsStringKind::Single
                        } else {
                            JsStringKind::Double
                        },
                        value: decode_js_literal(raw, quote),
                    });
                    blank_range(&mut masked, i, close + 1);
                    tracker.on_literal();
                    i = close + 1;
                    continue;
                }
                // Unterminated same-line quote: treat as ordinary code (JSX
                // text like `don't` must not mask the rest of the file).
                tracker.on_operator();
                i += 1;
            }
            b'`' => {
                let (content_end, after_end, dynamic, terminated) = scan_template(source, i);
                let content_start = i + 1;
                let kind = if dynamic {
                    JsStringKind::TemplateDynamic
                } else {
                    JsStringKind::TemplateStatic
                };
                let value = if terminated && !dynamic {
                    decode_js_literal(&source[content_start..content_end], b'`')
                } else {
                    None
                };
                strings.push(JsString {
                    start: i,
                    end: after_end,
                    content_start,
                    content_end,
                    kind,
                    value,
                });
                blank_range(&mut masked, i, after_end);
                tracker.on_literal();
                i = after_end.max(i + 1);
            }
            b'/' if tracker.regex_allowed() => {
                if let Some(end) = scan_js_regex(source, i) {
                    regexes.push((i, end));
                    blank_range(&mut masked, i, end);
                    tracker.on_literal();
                    i = end;
                } else {
                    i = tracker.consume_token(source, i);
                }
            }
            _ => i = tracker.consume_token(source, i),
        }
    }
    Lexed {
        no_comments: String::from_utf8(no_comments).expect("masking preserves UTF-8"),
        masked: String::from_utf8(masked).expect("masking preserves UTF-8"),
        strings,
        regexes,
    }
}
pub(super) fn scan_js_quote(source: &str, quote_idx: usize, quote: u8) -> Option<(usize, bool)> {
    let bytes = source.as_bytes();
    let mut j = quote_idx + 1;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            b'\n' | b'\r' => return None,
            byte if byte == quote => return Some((j, true)),
            _ => j += 1,
        }
    }
    None
}

/// Scan a template literal starting at the opening backtick, returning
/// `(content_end, after_end, dynamic, terminated)`.
pub(super) fn scan_template(source: &str, backtick_idx: usize) -> (usize, usize, bool, bool) {
    let (content_end, after_end, dynamic) = scan_template_inner(source, backtick_idx + 1);
    let terminated = content_end < source.len() && after_end > content_end;
    (content_end, after_end, dynamic, terminated)
}

pub(super) fn scan_template_inner(source: &str, start: usize) -> (usize, usize, bool) {
    let bytes = source.as_bytes();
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
                i = skip_template_expr(source, i + 2);
            }
            _ => i += 1,
        }
    }
    (bytes.len(), bytes.len(), dynamic)
}

pub(super) fn skip_template_expr(source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    let mut depth = 1usize;
    let mut tracker = JsLexTracker::new();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"') => {
                if let Some((close, _)) = scan_js_quote(source, i, quote) {
                    tracker.on_literal();
                    i = close + 1;
                } else {
                    tracker.on_operator();
                    i += 1;
                }
            }
            b'`' => {
                let (_, after_end, _, _) = scan_template(source, i);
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
                if let Some(after_end) = scan_js_regex(source, i) {
                    tracker.on_literal();
                    i = after_end;
                } else {
                    i = tracker.consume_token(source, i);
                }
            }
            b'{' => {
                depth += 1;
                i = tracker.consume_token(source, i);
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return i;
                }
                tracker.on_close_brace();
            }
            _ => i = tracker.consume_token(source, i),
        }
    }
    bytes.len()
}
pub(super) fn scan_js_regex(source: &str, slash_idx: usize) -> Option<usize> {
    let bytes = source.as_bytes();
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

pub(super) fn decode_js_literal(raw: &str, _quote: u8) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let escaped = chars.next()?;
        match escaped {
            '\n' => {}
            '\r' => {
                if chars.clone().next() == Some('\n') {
                    chars.next();
                }
            }
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'b' => out.push('\u{0008}'),
            'f' => out.push('\u{000c}'),
            'v' => out.push('\u{000b}'),
            '0' => out.push('\0'),
            'x' => {
                let mut hex = String::new();
                for _ in 0..2 {
                    hex.push(chars.next()?);
                }
                let value = u32::from_str_radix(&hex, 16).ok()?;
                out.push(char::from_u32(value)?);
            }
            'u' => {
                if chars.clone().next() == Some('{') {
                    chars.next();
                    let mut hex = String::new();
                    loop {
                        let next = chars.next()?;
                        if next == '}' {
                            break;
                        }
                        hex.push(next);
                    }
                    let value = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(value)?);
                } else {
                    let mut hex = String::new();
                    for _ in 0..4 {
                        hex.push(chars.next()?);
                    }
                    let value = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(value)?);
                }
            }
            other => out.push(other),
        }
    }
    Some(out)
}

pub(super) fn find_matching_ts_angle_masked(masked: &str, open: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    if bytes.get(open) != Some(&b'<') {
        return None;
    }
    let mut depth = 0i32;
    let mut i = open;
    while i < bytes.len() {
        if bytes[i] == b'>' && i > 0 && bytes[i - 1] == b'=' {
            i += 1;
            continue;
        }
        match bytes[i] {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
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

pub(super) fn find_matching_masked(
    masked: &str,
    open: usize,
    open_byte: u8,
    close_byte: u8,
) -> Option<usize> {
    let bytes = masked.as_bytes();
    if bytes.get(open) != Some(&open_byte) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if bytes[i] == open_byte {
            depth += 1;
        } else if bytes[i] == close_byte {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

pub(super) fn skip_ws(masked: &str, mut idx: usize) -> usize {
    let bytes = masked.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

pub(super) fn trim_range(masked: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = masked.as_bytes();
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

pub(super) fn split_top_level_masked(
    masked: &str,
    start: usize,
    end: usize,
) -> Vec<(usize, usize)> {
    let bytes = masked.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut range_start = start;
    let mut i = start;
    while i < end && i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                ranges.push((range_start, i));
                range_start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((range_start, end.min(bytes.len())));
    ranges
}

pub(super) fn trim_whitespace_slice(text: &str, start: usize, end: usize) -> &str {
    let bytes = text.as_bytes();
    let mut s = start.min(bytes.len());
    let mut e = end.min(bytes.len());
    while s < e && bytes[s].is_ascii_whitespace() {
        s += 1;
    }
    while e > s && bytes[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    &text[s..e]
}

pub(super) fn is_simple_js_ident(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() || !is_js_ident_start(bytes[0]) {
        return false;
    }
    bytes.iter().all(|byte| is_js_ident_byte(*byte))
}
