//! Python string/comment masking and lexical delimiter helpers.

use super::*;

// ---------------------------------------------------------------------------
// Python masking (strings + comments)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PyStringState {
    Code,
    Single(u8),
    Triple(u8),
}

/// One source line with string contents and comments blanked out.
///
/// `text` has exactly the same byte length as the original line, so byte
/// positions found in the masked text index the original line directly.
pub(super) struct MaskedLine {
    pub(super) text: String,
    pub(super) indent: usize,
    /// Whether the line starts a logical statement at bracket depth 0 (not a
    /// continuation line or a blank/comment-only line).
    pub(super) statement: bool,
}

/// Indentation width in columns, expanding tabs to Python's 8-column stops.
pub(super) fn indent_width(text: &str) -> usize {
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

pub(super) fn utf8_width(byte: u8) -> usize {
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

pub(super) fn mask_source(source: &str) -> Vec<MaskedLine> {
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

// ---------------------------------------------------------------------------
// Small lexical helpers
// ---------------------------------------------------------------------------

pub(super) fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

pub(super) fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

pub(super) fn scan_ident_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut end = start;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    end
}

pub(super) fn leading_ident(text: &str) -> &str {
    let bytes = text.as_bytes();
    if bytes.first().copied().is_none_or(|b| !is_ident_start(b)) {
        return "";
    }
    &text[..scan_ident_end(text, 0)]
}

pub(super) fn keyword_rest<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(keyword)?;
    if rest.is_empty() || rest.starts_with(|ch: char| ch.is_whitespace()) {
        Some(rest)
    } else {
        None
    }
}

pub(super) fn skip_ws(text: &str, mut pos: usize) -> usize {
    let bytes = text.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

/// Position of the bracket matching the one at `(start_line, start_col)`.
pub(super) fn find_matching_bracket(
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

/// Position of the first `:` at bracket depth 0 at or after `(start_line,
/// start_col)`, returning both line and column.
pub(super) fn find_statement_colon_pos(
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

pub(super) fn masked_joined_offset(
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

pub(super) fn line_for_joined_offset(base_line: usize, joined: &str, offset: usize) -> usize {
    base_line + joined[..offset.min(joined.len())].matches('\n').count()
}

pub(super) fn logical_statement_end(masked: &[MaskedLine], start: usize) -> usize {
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

pub(super) fn find_assignment_eq(text: &str, from: usize) -> Option<usize> {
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

/// Advance past a Python string literal starting at `start` (the opening
/// quote).
pub(super) fn advance_py_string(text: &str, start: usize) -> usize {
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

/// Find the matching delimiter for `open_idx` in a string expression,
/// ignoring delimiters inside string literals.
pub(super) fn matching_py_delim(text: &str, open_idx: usize, open: u8, close: u8) -> Option<usize> {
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
pub(super) fn find_top_level_byte(text: &str, target: u8) -> Option<usize> {
    find_top_level_byte_from(text, 0, target)
}

pub(super) fn find_top_level_byte_from(text: &str, from: usize, target: u8) -> Option<usize> {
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

/// Split `text` on `separator` at bracket depth 0 outside string literals.
pub(super) fn split_top_level_py(text: &str, separator: u8) -> Vec<&str> {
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

/// Strip balanced outer parentheses around a type/validator expression.
pub(super) fn strip_outer_parens(mut text: &str) -> &str {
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

pub(super) fn is_simple_py_identifier(text: &str) -> bool {
    let bytes = text.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    is_ident_start(first) && bytes.iter().skip(1).all(|byte| is_ident_byte(*byte))
}

pub(super) fn is_dotted_identifier(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed
        .split('.')
        .all(|part| is_simple_py_identifier(part.trim()))
}

pub(super) fn last_dotted_component(text: &str) -> &str {
    text.rsplit('.').next().unwrap_or(text).trim()
}

/// Parse a simple `callee(args)` expression, returning the dotted callee and
/// the raw argument text when the matching `)` closes the whole expression.
pub(super) fn parse_python_call(expr: &str) -> Option<(&str, &str)> {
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

pub(super) fn find_py_generic(text: &str) -> Option<(&str, &str)> {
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

pub(super) fn source_range(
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
