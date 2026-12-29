//! Shared Python lexical, masking, bracket, and literal helpers for `aiohttp`
//! and `python-ha` discovery.

use crate::core::discovery::Method;

/// Python's tab stop for indentation columns.
pub(crate) const TAB_WIDTH: usize = 8;

/// HTTP methods in deterministic report order.
pub(crate) const METHOD_ORDER: [Method; 7] = [
    Method::Get,
    Method::Post,
    Method::Put,
    Method::Patch,
    Method::Delete,
    Method::Head,
    Method::Options,
];

/// Map a Python handler/route method name to [`Method`].
pub(crate) fn method_for_name(name: &str) -> Option<Method> {
    match name {
        "get" => Some(Method::Get),
        "post" => Some(Method::Post),
        "put" => Some(Method::Put),
        "patch" => Some(Method::Patch),
        "delete" => Some(Method::Delete),
        "head" => Some(Method::Head),
        "options" => Some(Method::Options),
        _ => None,
    }
}

/// Map a case-insensitive HTTP verb string (e.g. `"GET"`) to [`Method`].
pub(crate) fn method_for_verb(verb: &str) -> Option<Method> {
    match verb.trim().to_ascii_lowercase().as_str() {
        "get" => Some(Method::Get),
        "post" => Some(Method::Post),
        "put" => Some(Method::Put),
        "patch" => Some(Method::Patch),
        "delete" => Some(Method::Delete),
        "head" => Some(Method::Head),
        "options" => Some(Method::Options),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Python masking (strings + comments)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PyStringState {
    Code,
    Single(u8),
    Triple(u8),
}

/// One source line with string contents and comments blanked out.
///
/// `text` has exactly the same byte length as the original line, so byte
/// positions found in the masked text index the original line directly.
pub(crate) struct MaskedLine {
    pub(crate) text: String,
    pub(crate) indent: usize,
    /// Whether the line starts a logical statement at bracket depth 0 (not a
    /// continuation line or a blank/comment-only line).
    pub(crate) statement: bool,
}

/// Indentation width in columns, expanding tabs to Python's 8-column stops.
pub(crate) fn indent_width(text: &str) -> usize {
    let mut width = 0usize;
    for byte in text.bytes() {
        match byte {
            b' ' => width += 1,
            b'\t' => width = (width / TAB_WIDTH + 1) * TAB_WIDTH,
            b'\x0c' => width = 0,
            _ => break,
        }
    }
    width
}

pub(crate) fn utf8_width(byte: u8) -> usize {
    if byte < 0x80 {
        1
    } else if byte < 0xe0 {
        2
    } else if byte < 0xf0 {
        3
    } else {
        4
    }
}

pub(crate) fn mask_source(source: &str) -> Vec<MaskedLine> {
    let mut state = PyStringState::Code;
    let mut depth = 0usize;
    let mut continued = false;
    let mut out = Vec::new();
    for line in source.lines() {
        let depth_start = depth;
        let mut bytes = line.as_bytes().to_vec();
        let mut i = 0usize;
        while i < bytes.len() {
            match state {
                PyStringState::Triple(quote) => {
                    if bytes[i] == quote
                        && bytes.get(i + 1) == Some(&quote)
                        && bytes.get(i + 2) == Some(&quote)
                    {
                        bytes[i..i + 3].fill(b' ');
                        state = PyStringState::Code;
                        i += 3;
                    } else {
                        bytes[i] = b' ';
                        i += 1;
                    }
                }
                PyStringState::Single(quote) => {
                    if bytes[i] == b'\\' {
                        bytes[i] = b' ';
                        let next = i + 1;
                        if next < bytes.len() {
                            let end = (next + utf8_width(bytes[next])).min(bytes.len());
                            bytes[next..end].fill(b' ');
                            i = end;
                        } else {
                            i += 1;
                        }
                    } else if bytes[i] == quote {
                        bytes[i] = b' ';
                        state = PyStringState::Code;
                        i += 1;
                    } else {
                        bytes[i] = b' ';
                        i += 1;
                    }
                }
                PyStringState::Code => match bytes[i] {
                    b'#' => {
                        bytes[i..].fill(b' ');
                        i = bytes.len();
                    }
                    quote @ (b'\'' | b'"') => {
                        let triple =
                            bytes.get(i + 1) == Some(&quote) && bytes.get(i + 2) == Some(&quote);
                        if triple {
                            bytes[i..i + 3].fill(b' ');
                            state = PyStringState::Triple(quote);
                            i += 3;
                        } else {
                            bytes[i] = b' ';
                            state = PyStringState::Single(quote);
                            i += 1;
                        }
                    }
                    b'(' | b'[' | b'{' => {
                        depth += 1;
                        i += 1;
                    }
                    b')' | b']' | b'}' => {
                        depth = depth.saturating_sub(1);
                        i += 1;
                    }
                    _ => i += 1,
                },
            }
        }
        let ends_with_backslash = line.trim_end().ends_with('\\');
        if matches!(state, PyStringState::Single(_)) && !ends_with_backslash {
            // Invalid Python (unterminated single-line string): fail safe by
            // treating the rest of the file as code again.
            state = PyStringState::Code;
        }
        let text = String::from_utf8(bytes).expect("masking preserves UTF-8");
        let indent = indent_width(&text);
        let statement = depth_start == 0 && !text.trim().is_empty() && !continued;
        out.push(MaskedLine {
            text,
            indent,
            statement,
        });
        continued = ends_with_backslash;
    }
    out
}

/// Remove `#` comments while preserving every byte length (comments become
/// spaces), so offsets still index the original line text.
pub(crate) fn strip_py_comments_preserve_len(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut state = PyStringState::Code;
    let mut i = 0usize;
    while i < bytes.len() {
        match state {
            PyStringState::Triple(quote) => {
                if bytes[i] == quote
                    && bytes.get(i + 1) == Some(&quote)
                    && bytes.get(i + 2) == Some(&quote)
                {
                    state = PyStringState::Code;
                    i += 3;
                } else {
                    i += 1;
                }
            }
            PyStringState::Single(quote) => {
                if bytes[i] == b'\\' {
                    i += 1;
                    if i < bytes.len() {
                        i = (i + utf8_width(bytes[i])).min(bytes.len());
                    }
                } else if bytes[i] == quote || bytes[i] == b'\n' {
                    state = PyStringState::Code;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            PyStringState::Code => match bytes[i] {
                b'#' => {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        out[i] = b' ';
                        i += 1;
                    }
                }
                quote @ (b'\'' | b'"') => {
                    let triple =
                        bytes.get(i + 1) == Some(&quote) && bytes.get(i + 2) == Some(&quote);
                    if triple {
                        state = PyStringState::Triple(quote);
                        i += 3;
                    } else {
                        state = PyStringState::Single(quote);
                        i += 1;
                    }
                }
                _ => i += 1,
            },
        }
    }
    String::from_utf8(out).expect("comment stripping preserves UTF-8")
}

// ---------------------------------------------------------------------------
// Small lexical helpers
// ---------------------------------------------------------------------------

pub(crate) fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

pub(crate) fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

pub(crate) fn scan_ident_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut end = start;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    end
}

pub(crate) fn leading_ident(text: &str) -> &str {
    let bytes = text.as_bytes();
    if bytes.first().copied().is_none_or(|b| !is_ident_start(b)) {
        return "";
    }
    &text[..scan_ident_end(text, 0)]
}

/// The rest of `text` after `keyword`, when it is followed by whitespace.
pub(crate) fn keyword_rest<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(keyword)?;
    if rest.is_empty() || rest.starts_with(|ch: char| ch.is_whitespace()) {
        Some(rest)
    } else {
        None
    }
}

pub(crate) fn skip_ws(text: &str, mut pos: usize) -> usize {
    let bytes = text.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

/// Position of the first `:` at bracket depth 0 at or after `(line, col)`.
pub(crate) fn find_statement_colon(
    masked: &[MaskedLine],
    start_line: usize,
    start_col: usize,
) -> Option<usize> {
    find_statement_colon_pos(masked, start_line, start_col).map(|(line_idx, _)| line_idx)
}

/// Position of the first `:` at bracket depth 0 at or after `(start_line,
/// start_col)`, returning both line and column.
pub(crate) fn find_statement_colon_pos(
    masked: &[MaskedLine],
    start_line: usize,
    start_col: usize,
) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    for (line_idx, line) in masked.iter().enumerate().skip(start_line) {
        let bytes = line.text.as_bytes();
        let from = if line_idx == start_line { start_col } else { 0 };
        for (col, &byte) in bytes.iter().enumerate().skip(from) {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b':' if depth == 0 => return Some((line_idx, col)),
                _ => {}
            }
        }
    }
    None
}

/// Position of the bracket matching the one at `(start_line, start_col)`.
pub(crate) fn find_matching_bracket(
    masked: &[MaskedLine],
    start_line: usize,
    start_col: usize,
    open: u8,
    close: u8,
) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    for (line_idx, line) in masked.iter().enumerate().skip(start_line) {
        let bytes = line.text.as_bytes();
        let from = if line_idx == start_line { start_col } else { 0 };
        for (col, &byte) in bytes.iter().enumerate().skip(from) {
            if byte == open {
                depth += 1;
            } else if byte == close {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some((line_idx, col));
                }
            }
        }
    }
    None
}

/// Line of the first `:` at bracket depth 0 after `(line, col)`.
pub(crate) fn find_colon_after(masked: &[MaskedLine], position: (usize, usize)) -> Option<usize> {
    let mut depth = 0usize;
    for (line_idx, line) in masked.iter().enumerate().skip(position.0) {
        let bytes = line.text.as_bytes();
        let from = if line_idx == position.0 {
            position.1 + 1
        } else {
            0
        };
        for &byte in bytes.iter().skip(from) {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b':' if depth == 0 => return Some(line_idx),
                _ => {}
            }
        }
    }
    None
}

pub(crate) fn find_signature_colon(
    masked: &[MaskedLine],
    close: (usize, usize),
    sig_end_line: usize,
) -> Option<(usize, usize)> {
    let mut depth = 0isize;
    for (line_idx, line) in masked
        .iter()
        .enumerate()
        .take(sig_end_line + 1)
        .skip(close.0)
    {
        let bytes = line.text.as_bytes();
        let from = if line_idx == close.0 { close.1 + 1 } else { 0 };
        for (col, &byte) in bytes.iter().enumerate().skip(from) {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b':' if depth == 0 => return Some((line_idx, col)),
                _ => {}
            }
        }
    }
    None
}

/// Position of the `=` assignment operator at depth 0 at or after `from`.
pub(crate) fn find_assignment_eq(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'=' if depth == 0
                && bytes.get(i + 1) != Some(&b'=')
                && (i == 0 || !matches!(bytes[i - 1], b'=' | b'!' | b'<' | b'>')) =>
            {
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

pub(crate) fn find_top_level_assign(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = from.min(bytes.len());
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        if byte == b'=' && depth == 0 {
            let prev = if i > 0 { bytes[i - 1] } else { 0 };
            let next = bytes.get(i + 1).copied().unwrap_or(0);
            if !matches!(prev, b'=' | b'!' | b'<' | b'>' | b':') && next != b'=' {
                return Some(i);
            }
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

pub(crate) fn masked_joined_offset(
    masked: &[MaskedLine],
    base_line: usize,
    line_idx: usize,
    col: usize,
) -> usize {
    let mut offset = 0usize;
    for line in masked.iter().take(line_idx).skip(base_line) {
        offset += line.text.len() + 1;
    }
    offset + col
}

pub(crate) fn line_for_joined_offset(base_line: usize, joined: &str, offset: usize) -> usize {
    base_line + joined[..offset.min(joined.len())].matches('\n').count()
}

pub(crate) fn logical_statement_end(masked: &[MaskedLine], start: usize) -> usize {
    let mut depth = 0usize;
    for (idx, line) in masked.iter().enumerate().skip(start) {
        for &byte in line.text.as_bytes() {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        let continued = line.text.trim_end().ends_with('\\');
        if depth == 0 && !continued {
            return idx;
        }
    }
    masked.len().saturating_sub(1)
}

pub(crate) fn source_range(
    lines: &[String],
    start_line: usize,
    start_col: usize,
    end_line: usize,
    end_col: usize,
) -> String {
    if start_line == end_line {
        return lines[start_line][start_col..end_col].to_owned();
    }
    let mut text = lines[start_line][start_col..].to_owned();
    for line in lines.iter().take(end_line).skip(start_line + 1) {
        text.push('\n');
        text.push_str(line);
    }
    text.push('\n');
    text.push_str(&lines[end_line][..end_col]);
    text
}

// ---------------------------------------------------------------------------
// Python string-literal scanning
// ---------------------------------------------------------------------------

/// One string literal found in source text.
pub(crate) struct PyLiteral {
    /// Literal content, or `None` for an f-string (dynamic).
    pub(crate) value: Option<String>,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

fn is_py_string_prefix(ident: &str) -> bool {
    !ident.is_empty()
        && ident.len() <= 2
        && ident
            .bytes()
            .all(|byte| matches!(byte, b'r' | b'R' | b'b' | b'B' | b'u' | b'U' | b'f' | b'F'))
}

/// Parse the literal whose opening quote is at `quote_idx`.
fn parse_py_literal(text: &str, quote_idx: usize, quote: u8) -> (PyLiteral, usize) {
    let bytes = text.as_bytes();
    let triple =
        bytes.get(quote_idx + 1) == Some(&quote) && bytes.get(quote_idx + 2) == Some(&quote);
    let delim = if triple { 3 } else { 1 };
    let mut prefix_start = quote_idx;
    while prefix_start > 0 && bytes[prefix_start - 1].is_ascii_alphabetic() {
        prefix_start -= 1;
    }
    let is_f = text[prefix_start..quote_idx]
        .bytes()
        .any(|byte| matches!(byte, b'f' | b'F'));
    let content_start = quote_idx + delim;
    let mut j = content_start;
    let mut close = None;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == quote {
            if triple {
                if bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote) {
                    close = Some(j);
                    break;
                }
                j += 1;
            } else {
                close = Some(j);
                break;
            }
        } else {
            j += 1;
        }
    }
    match close {
        Some(close) => {
            let value = if is_f {
                None
            } else {
                Some(text[content_start..close].to_owned())
            };
            (
                PyLiteral {
                    value,
                    start: prefix_start,
                    end: close + delim,
                },
                close + delim,
            )
        }
        None => (
            PyLiteral {
                value: None,
                start: prefix_start,
                end: bytes.len(),
            },
            bytes.len(),
        ),
    }
}

/// Scan `text` for Python string literals, skipping comments.
pub(crate) fn scan_py_literals(text: &str) -> Vec<PyLiteral> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            quote @ (b'\'' | b'"') => {
                let (literal, next) = parse_py_literal(text, i, quote);
                out.push(literal);
                i = next;
            }
            byte if byte.is_ascii_alphabetic() => {
                let start = i;
                while i < bytes.len() && is_ident_byte(bytes[i]) {
                    i += 1;
                }
                let ident = &text[start..i];
                if i < bytes.len() && matches!(bytes[i], b'\'' | b'"') && is_py_string_prefix(ident)
                {
                    let (literal, next) = parse_py_literal(text, i, bytes[i]);
                    out.push(PyLiteral {
                        value: literal.value,
                        start,
                        end: next,
                    });
                    i = next;
                }
            }
            _ => i += 1,
        }
    }
    out
}

/// A single-line assignment value: a static string or a dynamic expression.
pub(crate) enum LiteralValue {
    Static(String),
    Dynamic,
}

pub(crate) fn parse_literal_after(line: &str, from: usize) -> LiteralValue {
    let rest = &line[from.min(line.len())..];
    let literals = scan_py_literals(rest);
    let Some(first) = literals.first() else {
        return LiteralValue::Dynamic;
    };
    if !rest[..first.start].trim().is_empty() {
        return LiteralValue::Dynamic;
    }
    let Some(value) = first.value.clone() else {
        return LiteralValue::Dynamic;
    };
    let trailing = rest[first.end..].trim_start();
    if !trailing.is_empty() && !trailing.starts_with('#') {
        return LiteralValue::Dynamic;
    }
    LiteralValue::Static(value)
}

/// Advance past a Python string literal starting at `start` (the opening quote).
pub(crate) fn advance_py_string(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    if start >= bytes.len() {
        return start;
    }
    let quote = bytes[start];
    let triple = bytes.get(start + 1) == Some(&quote) && bytes.get(start + 2) == Some(&quote);
    let delim = if triple { 3 } else { 1 };
    let mut i = start + delim;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i < bytes.len() {
                i = (i + utf8_width(bytes[i])).min(bytes.len());
            }
            continue;
        }
        if bytes[i] == quote {
            if triple {
                if bytes.get(i + 1) == Some(&quote) && bytes.get(i + 2) == Some(&quote) {
                    return i + 3;
                }
                i += 1;
            } else {
                return i + 1;
            }
        } else if !triple && bytes[i] == b'\n' {
            return i;
        } else {
            i += 1;
        }
    }
    bytes.len()
}

/// Find the matching delimiter for `open_idx` in a string expression, ignoring
/// delimiters inside string literals.
pub(crate) fn matching_py_delim(text: &str, open_idx: usize, open: u8, close: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx) != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        if byte == open {
            depth += 1;
        } else if byte == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Find the first `target` byte at bracket depth 0 outside string literals.
pub(crate) fn find_top_level_byte(text: &str, target: u8) -> Option<usize> {
    find_top_level_byte_from(text, 0, target)
}

pub(crate) fn find_top_level_byte_from(text: &str, from: usize, target: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = from.min(bytes.len());
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        if byte == target && depth == 0 {
            return Some(i);
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

pub(crate) fn find_top_level_colon(text: &str) -> Option<usize> {
    find_top_level_byte(text, b':')
}

/// Split `text` on `separator` at bracket depth 0 outside string literals.
pub(crate) fn split_top_level_py(text: &str, separator: u8) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0isize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        if byte == separator && depth == 0 {
            parts.push(&text[start..i]);
            start = i + 1;
        } else {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                _ => {}
            }
        }
        i += 1;
    }
    parts.push(&text[start..]);
    parts
}

/// Split `text[start..end]` on commas at bracket depth 0.
pub(crate) fn split_top_level_elements(
    text: &str,
    start: usize,
    end: usize,
) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut element_start = start;
    let mut i = start;
    while i < end {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                ranges.push((element_start, i));
                element_start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((element_start, end));
    ranges
}

/// Static value of one element that consists solely of string literals
/// (implicit concatenation is joined). Returns the value and the offset of
/// the first literal within `element`.
pub(crate) fn element_static_value(element: &str) -> Option<(String, usize)> {
    let literals = scan_py_literals(element);
    if literals.is_empty() {
        return None;
    }
    let mut value = String::new();
    let mut cursor = 0usize;
    let mut first_start = None;
    for literal in &literals {
        if !is_ignorable_gap(&element[cursor..literal.start]) {
            return None;
        }
        let Some(text) = &literal.value else {
            return None;
        };
        if first_start.is_none() {
            first_start = Some(literal.start);
        }
        value.push_str(text);
        cursor = literal.end;
    }
    if !is_ignorable_gap(&element[cursor..]) {
        return None;
    }
    Some((value, first_start.unwrap_or(0)))
}

/// Whether `gap` contains only whitespace and `#` comments.
pub(crate) fn is_ignorable_gap(gap: &str) -> bool {
    gap.split('\n').all(|line| {
        let code = line.split('#').next().unwrap_or("");
        code.trim().is_empty()
    })
}

/// Strip balanced outer parentheses around a type/validator expression.
pub(crate) fn strip_outer_parens(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim();
        if !trimmed.starts_with('(') {
            return trimmed;
        }
        if matching_py_delim(trimmed, 0, b'(', b')') == Some(trimmed.len() - 1) {
            text = &trimmed[1..trimmed.len() - 1];
        } else {
            return trimmed;
        }
    }
}

pub(crate) fn is_simple_py_identifier(text: &str) -> bool {
    let bytes = text.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    is_ident_start(first) && bytes.iter().skip(1).all(|byte| is_ident_byte(*byte))
}

pub(crate) fn is_dotted_identifier(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed
        .split('.')
        .all(|part| is_simple_py_identifier(part.trim()))
}

pub(crate) fn last_dotted_component(text: &str) -> &str {
    text.rsplit('.').next().unwrap_or(text).trim()
}

/// Parse a simple `callee(args)` expression, returning the dotted callee and
/// the raw argument text when the matching `)` closes the whole expression.
pub(crate) fn parse_python_call(expr: &str) -> Option<(&str, &str)> {
    let trimmed = expr.trim();
    let open = find_top_level_byte(trimmed, b'(')?;
    let close = matching_py_delim(trimmed, open, b'(', b')')?;
    if close != trimmed.len() - 1 {
        return None;
    }
    let callee = trimmed[..open].trim();
    if !is_dotted_identifier(callee) {
        return None;
    }
    Some((callee, &trimmed[open + 1..close]))
}

pub(crate) fn find_py_generic(text: &str) -> Option<(&str, &str)> {
    let open = find_top_level_byte(text, b'[')?;
    let close = matching_py_delim(text, open, b'[', b']')?;
    if close != text.len() - 1 {
        return None;
    }
    let base = text[..open].trim();
    if base.is_empty() {
        return None;
    }
    Some((base, text[open + 1..close].trim()))
}

/// One function range inside a masked Python file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FunctionRange {
    pub(crate) name: String,
    pub(crate) def_line: usize,
    pub(crate) body_start: usize,
    pub(crate) body_end: usize,
}

pub(crate) fn collect_function_ranges(masked: &[MaskedLine]) -> Vec<FunctionRange> {
    let mut out = Vec::new();
    for (line_idx, line) in masked.iter().enumerate() {
        if !line.statement {
            continue;
        }
        let text = &line.text;
        let trimmed = text.trim_start();
        let leading = text.len() - trimmed.len();
        let (def_rel, rest_after_def) = if let Some(async_rest) = keyword_rest(trimmed, "async") {
            let async_ws = async_rest.len() - async_rest.trim_start().len();
            let async_end = trimmed.len() - async_rest.len();
            let candidate = &trimmed[async_end + async_ws..];
            let Some(def_rest) = keyword_rest(candidate, "def") else {
                continue;
            };
            (async_end + async_ws, def_rest)
        } else if let Some(def_rest) = keyword_rest(trimmed, "def") {
            (0, def_rest)
        } else {
            continue;
        };
        let ws = rest_after_def.len() - rest_after_def.trim_start().len();
        let name_start = def_rel + "def".len() + ws;
        let name = leading_ident(&trimmed[name_start..]);
        if name.is_empty() {
            continue;
        }
        let name_end_col = leading + name_start + name.len();
        let Some((sig_end, _)) = find_statement_colon_pos(masked, line_idx, name_end_col) else {
            continue;
        };
        let def_indent = line.indent;
        let body_start = sig_end;
        let body_end = masked[sig_end + 1..]
            .iter()
            .position(|line| line.statement && line.indent <= def_indent)
            .map_or(masked.len(), |offset| sig_end + 1 + offset);
        out.push(FunctionRange {
            name: name.to_owned(),
            def_line: line_idx,
            body_start,
            body_end,
        });
    }
    out
}
