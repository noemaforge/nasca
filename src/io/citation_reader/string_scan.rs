use super::*;

use crate::core::lexical::{self, Family};
use crate::io::go_lex::{go_string_literal_at, lex_go, skip_go_literal_at};
use crate::io::js_lex::JsLexTracker;

pub(super) fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Identifier character predicate for Unicode boundary checks. Non-ASCII
/// non-whitespace characters (combining marks, zero-width joiners, etc.) are
/// treated as identifier characters fail-closed so `cafe\u{0301}id` cannot
/// expose `id` as a boundary match.
pub(super) fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || (!ch.is_ascii() && !ch.is_whitespace())
}

pub(super) fn is_ident_char_in(ch: char, language: AnchorLanguage) -> bool {
    is_ident_char(ch) || (language == AnchorLanguage::JavaScript && ch == '$')
}

pub(super) fn left_ident_boundary(text: &str, idx: usize) -> bool {
    left_ident_boundary_in(text, idx, AnchorLanguage::Rust)
}

pub(super) fn right_ident_boundary(text: &str, end: usize) -> bool {
    right_ident_boundary_in(text, end, AnchorLanguage::Rust)
}

pub(super) fn left_ident_boundary_in(text: &str, idx: usize, language: AnchorLanguage) -> bool {
    text[..idx]
        .chars()
        .next_back()
        .is_none_or(|ch| !is_ident_char_in(ch, language))
}

pub(super) fn right_ident_boundary_in(text: &str, end: usize, language: AnchorLanguage) -> bool {
    text[end..]
        .chars()
        .next()
        .is_none_or(|ch| !is_ident_char_in(ch, language))
}

/// Find the next char-boundary index after `idx` in `text`.
pub(super) fn next_char_boundary(text: &str, idx: usize) -> usize {
    idx + text[idx..].chars().next().map_or(1, char::len_utf8)
}

/// One quoted string literal found by [`find_string_spans`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StringSpan {
    pub(super) content_start: usize,
    /// Byte offset of the closing quote, or `text.len()` if unterminated.
    pub(super) content_end: usize,
    pub(super) quote: u8,
}

/// Byte index of the `"` closing the double-quoted string whose content starts
/// at `content_start`, or `None` if unterminated. Backslash escapes are
/// honored.
pub(super) fn closing_double_quote(text: &str, content_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == b'"' {
            return Some(j);
        }
        j += 1;
    }
    None
}

/// Byte index of the `'` closing a single-quoted literal on the **same line**
/// as `content_start`, or `None`.
///
/// Language-aware:
///
/// - Python: ordinary single-quoted strings with backslash escapes,
///   closed on the same line, are accepted regardless of content (including
///   `;` or `"`).
/// - Rust: only char literals (`'x'`, `'\n'`, `'\u{..}'`, `'\x7f'`) are
///   accepted. Lifetimes (`'a`, `&'a str`, `<'a>`) and unpaired apostrophes
///   never open a span and never pair with later apostrophes.
pub(super) fn closing_single_quote_on_line(
    text: &str,
    content_start: usize,
    language: AnchorLanguage,
) -> Option<usize> {
    match language {
        AnchorLanguage::Rust => closing_rust_char_literal(text, content_start),
        AnchorLanguage::Python => closing_python_single_quote_on_line(text, content_start),
        AnchorLanguage::JavaScript => closing_js_single_quote(text, content_start),
        AnchorLanguage::Go => closing_go_rune_literal(text, content_start),
        AnchorLanguage::Other(family) => {
            closed_literal_at(text, content_start - 1, family).map(|(_, after)| after - 1)
        }
    }
}

/// Closing quote index of a Go rune literal whose content starts at
/// `content_start`, or `None` when it is not closed on the same line.
///
/// Go rune escapes include `\n`, `\'`, `\xNN`, `\uNNNN`, `\UNNNNNNNN` and
/// octal `\NNN`; the scanner skips the escape body so an escaped quote is not
/// mistaken for the closer.
pub(super) fn closing_go_rune_literal(text: &str, content_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = content_start;
    match *bytes.get(i)? {
        b'\'' | b'\n' | b'\r' => return None,
        b'\\' => {
            i += 1;
            match *bytes.get(i)? {
                b'u' => i += 5,
                b'U' => i += 9,
                b'x' => i += 3,
                b'0'..=b'7' => {
                    i += 1;
                    for _ in 0..2 {
                        if matches!(bytes.get(i), Some(b'0'..=b'7')) {
                            i += 1;
                        }
                    }
                }
                _ => i += 1,
            }
        }
        _ => {
            let ch = text[i..].chars().next()?;
            i += ch.len_utf8();
        }
    }
    (bytes.get(i) == Some(&b'\'')).then_some(i)
}

/// Closing quote for a JavaScript single-quoted literal, which must close on
/// the same line (honoring backslash escapes and line continuations).
pub(super) fn closing_js_single_quote(text: &str, content_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                // Backslash-newline is a legal JS line continuation; keep
                // scanning the following line.
                j += 2;
            }
            b'\n' => return None,
            b'\'' => return Some(j),
            _ => j += 1,
        }
    }
    None
}

pub(super) fn closing_python_single_quote_on_line(
    text: &str,
    content_start: usize,
) -> Option<usize> {
    closing_python_quote_on_line(text, content_start, b'\'')
}

pub(super) fn closing_python_quote_on_line(
    text: &str,
    content_start: usize,
    quote: u8,
) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() || bytes[j + 1] == b'\n' {
                    return None;
                }
                j += 2;
            }
            b'\n' => return None,
            byte if byte == quote => return Some(j),
            _ => j += 1,
        }
    }
    None
}

/// Parse a Rust char literal whose content starts at `content_start`,
/// returning the closing `'` index. Lifetimes and multi-character content are
/// rejected (fail closed).
pub(super) fn closing_rust_char_literal(text: &str, content_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = content_start;
    match *bytes.get(i)? {
        b'\'' | b'\n' => return None,
        b'\\' => {
            i += 1;
            match *bytes.get(i)? {
                b'u' => {
                    i += 1;
                    if bytes.get(i) != Some(&b'{') {
                        return None;
                    }
                    i += 1;
                    while i < bytes.len() && bytes[i] != b'}' {
                        if bytes[i] == b'\n' || bytes[i] == b'\'' {
                            return None;
                        }
                        i += 1;
                    }
                    if bytes.get(i) != Some(&b'}') {
                        return None;
                    }
                    i += 1;
                }
                b'x' => {
                    i += 1;
                    for _ in 0..2 {
                        if !bytes.get(i).is_some_and(u8::is_ascii_hexdigit) {
                            return None;
                        }
                        i += 1;
                    }
                }
                b'\n' => return None,
                _ => {
                    let ch = text[i..].chars().next()?;
                    i += ch.len_utf8();
                }
            }
        }
        _ => {
            let ch = text[i..].chars().next()?;
            if ch == '\n' || ch == '\'' {
                return None;
            }
            i += ch.len_utf8();
        }
    }
    (bytes.get(i) == Some(&b'\'')).then_some(i)
}

/// Closing quote index for the quote at `quote_idx` (`"` or `'`), using the
/// language-aware scanner. For Python, triple-quoted and f-string literals are
/// recognized and the closing delimiter start index is returned.
pub(super) fn closing_quote_index(
    text: &str,
    quote_idx: usize,
    language: AnchorLanguage,
) -> Option<usize> {
    let bytes = text.as_bytes();
    let quote = *bytes.get(quote_idx)?;
    if language == AnchorLanguage::JavaScript && (quote == b'"' || quote == b'\'') {
        let content_start = quote_idx + 1;
        let close = if quote == b'"' {
            closing_js_double_quote(text, content_start)
        } else {
            closing_js_single_quote(text, content_start)
        };
        return close;
    }
    if language == AnchorLanguage::Python && (quote == b'"' || quote == b'\'') {
        let start = PythonStringStart {
            quote_idx,
            quote,
            triple: bytes.get(quote_idx + 1) == Some(&quote)
                && bytes.get(quote_idx + 2) == Some(&quote),
            is_f: false,
        };
        let (_, content_end, after_end) = scan_python_string_literal(text, start);
        return (content_end < bytes.len() && after_end > quote_idx).then_some(content_end);
    }
    match quote {
        b'"' => closing_double_quote(text, quote_idx + 1),
        b'\'' => closing_single_quote_on_line(text, quote_idx + 1, language),
        _ => None,
    }
}

/// Detected Python string literal start (optional prefix + opening quote).
#[derive(Debug, Clone, Copy)]
pub(super) struct PythonStringStart {
    quote_idx: usize,
    quote: u8,
    triple: bool,
    pub(super) is_f: bool,
}

/// Detect a Python string literal starting at `idx` (at an optional prefix or
/// at the opening quote). Prefixes: `r`/`u`/`b`/`f`/`br`/`rb`/`fr`/`rf`
/// (case-insensitive) at an identifier token boundary.
pub(super) fn python_string_start_at(text: &str, idx: usize) -> Option<PythonStringStart> {
    let bytes = text.as_bytes();
    let first = *bytes.get(idx)?;
    let (prefix_len, is_f) = if first == b'"' || first == b'\'' {
        (0, false)
    } else {
        if !left_ident_boundary(text, idx) {
            return None;
        }
        let lower1 = first.to_ascii_lowercase();
        let lower2 = bytes.get(idx + 1).map(|b| b.to_ascii_lowercase());
        let mut found = None;
        if let Some(second) = lower2
            && matches!(
                (lower1, second),
                (b'b', b'r') | (b'r', b'b') | (b'f', b'r') | (b'r', b'f')
            )
            && matches!(bytes.get(idx + 2), Some(b'"' | b'\''))
        {
            found = Some((2, lower1 == b'f' || second == b'f'));
        }
        if found.is_none()
            && matches!(lower1, b'r' | b'u' | b'b' | b'f')
            && matches!(bytes.get(idx + 1), Some(b'"' | b'\''))
        {
            found = Some((1, lower1 == b'f'));
        }
        found?
    };
    let quote_idx = idx + prefix_len;
    let quote = *bytes.get(quote_idx)?;
    let triple =
        bytes.get(quote_idx + 1) == Some(&quote) && bytes.get(quote_idx + 2) == Some(&quote);
    Some(PythonStringStart {
        quote_idx,
        quote,
        triple,
        is_f,
    })
}

/// Scan a Python string literal, returning `(content_start, content_end,
/// after_end)`. Unterminated literals fail closed by extending to text end.
pub(super) fn scan_python_string_literal(
    text: &str,
    start: PythonStringStart,
) -> (usize, usize, usize) {
    let bytes = text.as_bytes();
    if start.triple {
        let content_start = start.quote_idx + 3;
        let close = if start.is_f {
            find_python_triple_fstring_close(text, content_start, start.quote)
        } else {
            find_python_triple_close_in_text(text, content_start, start.quote)
        };
        match close {
            Some((content_end, after_end)) => (content_start, content_end, after_end),
            None => (content_start, bytes.len(), bytes.len()),
        }
    } else {
        let content_start = start.quote_idx + 1;
        let close = if start.is_f {
            find_python_fstring_close(text, content_start, start.quote)
        } else {
            find_python_quote_close_in_text(text, content_start, start.quote)
        };
        match close {
            Some((content_end, after_end)) => (content_start, content_end, after_end),
            None => (content_start, bytes.len(), bytes.len()),
        }
    }
}

/// Closing quote of a non-triple Python string, honoring backslash escapes
/// (including backslash-newline continuations).
pub(super) fn find_python_quote_close_in_text(
    text: &str,
    content_start: usize,
    quote: u8,
) -> Option<(usize, usize)> {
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
            byte if byte == quote => return Some((j, j + 1)),
            _ => j += 1,
        }
    }
    None
}

/// Closing triple quote of a Python triple-quoted string (which may span
/// lines), honoring backslash escapes.
pub(super) fn find_python_triple_close_in_text(
    text: &str,
    content_start: usize,
    quote: u8,
) -> Option<(usize, usize)> {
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
            byte if byte == quote => {
                if bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote) {
                    return Some((j, j + 3));
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    None
}

/// Closing quote of a Python f-string, skipping `{...}` expression regions
/// (including nested quotes and balanced braces) before pairing the outer
/// quote. Handles PEP 701 nested same-quote strings such as
/// `f"{d["field_x"]}"`.
pub(super) fn find_python_fstring_close(
    text: &str,
    content_start: usize,
    quote: u8,
) -> Option<(usize, usize)> {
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
            b'{' => {
                if bytes.get(j + 1) == Some(&b'{') {
                    j += 2;
                    continue;
                }
                j = scan_python_fstring_expr(text, j + 1, false)?;
            }
            b'}' => {
                if bytes.get(j + 1) == Some(&b'}') {
                    j += 2;
                } else {
                    j += 1;
                }
            }
            byte if byte == quote => return Some((j, j + 1)),
            _ => j += 1,
        }
    }
    None
}

/// Closing triple quote of a triple-quoted Python f-string, skipping `{...}`
/// expression regions (which may contain nested triple-quoted strings and
/// newlines) until the matching outer triple close.
pub(super) fn find_python_triple_fstring_close(
    text: &str,
    content_start: usize,
    quote: u8,
) -> Option<(usize, usize)> {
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
            b'{' => {
                if bytes.get(j + 1) == Some(&b'{') {
                    j += 2;
                    continue;
                }
                j = scan_python_fstring_expr(text, j + 1, true)?;
            }
            b'}' => {
                if bytes.get(j + 1) == Some(&b'}') {
                    j += 2;
                } else {
                    j += 1;
                }
            }
            byte if byte == quote => {
                if bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote) {
                    return Some((j, j + 3));
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    None
}

/// Scan a Python f-string expression region starting just after `{`; returns
/// the index just after the matching `}`.
pub(super) fn scan_python_fstring_expr(
    text: &str,
    start: usize,
    allow_newlines: bool,
) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 1usize;
    let mut j = start;
    while j < bytes.len() {
        match bytes[j] {
            b'{' => {
                depth += 1;
                j += 1;
            }
            b'}' => {
                depth = depth.checked_sub(1)?;
                j += 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            b'\n' => {
                if !allow_newlines {
                    return None;
                }
                j += 1;
            }
            quote @ (b'"' | b'\'') => {
                let nested = PythonStringStart {
                    quote_idx: j,
                    quote,
                    triple: bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote),
                    is_f: false,
                };
                let (_, _, after_end) = scan_python_string_literal(text, nested);
                if after_end <= j {
                    return None;
                }
                j = after_end;
            }
            _ => j += 1,
        }
    }
    None
}

/// Detect a Rust raw string prefix (`r"..."`, `r#"..."#`, `br"..."`) starting
/// at `idx`, returning `(content_start, hash_count)`.
pub(super) fn rust_raw_string_prefix(text: &str, idx: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = idx;
    if matches!(bytes.get(i), Some(b'b' | b'c')) {
        i += 1;
    }
    if bytes.get(i) != Some(&b'r') {
        return None;
    }
    i += 1;
    let mut hashes = 0;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    if bytes.get(i) == Some(&b'"') {
        Some((i + 1, hashes))
    } else {
        None
    }
}

/// Find the closing delimiter of a Rust raw string, returning
/// `(content_end, after_end)`.
pub(super) fn find_raw_string_close(
    text: &str,
    content_start: usize,
    hashes: usize,
) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        if bytes[j] == b'"' {
            let mut k = 0;
            while k < hashes && bytes.get(j + 1 + k) == Some(&b'#') {
                k += 1;
            }
            if k == hashes {
                return Some((j, j + 1 + hashes));
            }
        }
        j += 1;
    }
    None
}

/// The string literal starting at `idx` under `family`'s quote rules, as
/// `(content, after_end)`, or `None` when it never closes on its line.
pub(super) fn closed_literal_at(text: &str, idx: usize, family: Family) -> Option<(&str, usize)> {
    let span = lexical::string_span_at(family, text, idx)?;
    (text.as_bytes().get(span.content_end) == Some(&span.quote)).then(|| {
        (
            &text[span.content_start..span.content_end],
            span.content_end + 1,
        )
    })
}

/// Parse a string literal starting at `idx` (including Rust raw strings and
/// Python prefixes/triple/f-strings), returning `(content, after_end)`.
pub(super) fn string_literal_at(
    text: &str,
    idx: usize,
    language: AnchorLanguage,
) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if let AnchorLanguage::Other(family) = language {
        return closed_literal_at(text, idx, family);
    }
    if language == AnchorLanguage::JavaScript {
        return js_string_literal_at(text, idx);
    }
    if language == AnchorLanguage::Go {
        return go_string_literal_at(text, idx);
    }
    if language == AnchorLanguage::Python {
        let start = python_string_start_at(text, idx)?;
        let (content_start, content_end, after_end) = scan_python_string_literal(text, start);
        if content_end >= bytes.len() {
            return None;
        }
        return Some((&text[content_start..content_end], after_end));
    }
    if let Some((content_start, hashes)) = rust_raw_string_prefix(text, idx) {
        let (content_end, after_end) = find_raw_string_close(text, content_start, hashes)?;
        return Some((&text[content_start..content_end], after_end));
    }
    match bytes.get(idx)? {
        b'"' => {
            let close = closing_double_quote(text, idx + 1)?;
            Some((&text[idx + 1..close], close + 1))
        }
        b'\'' => {
            let close = closing_single_quote_on_line(text, idx + 1, language)?;
            Some((&text[idx + 1..close], close + 1))
        }
        _ => None,
    }
}

/// If a string literal starts at `idx`, return the byte index just after it
/// (unterminated strings mask the rest of the text).
pub(super) fn skip_string_literal_at(
    text: &str,
    idx: usize,
    language: AnchorLanguage,
) -> Option<usize> {
    let bytes = text.as_bytes();
    if let AnchorLanguage::Other(family) = language {
        return lexical::string_span_at(family, text, idx)
            .map(|span| (span.content_end + 1).min(text.len()));
    }
    if language == AnchorLanguage::JavaScript {
        return js_skip_literal_at(text, idx);
    }
    if language == AnchorLanguage::Go {
        return skip_go_literal_at(text, idx);
    }
    if language == AnchorLanguage::Python {
        let start = python_string_start_at(text, idx)?;
        let (_, _, after_end) = scan_python_string_literal(text, start);
        return Some(after_end);
    }
    if let Some((content_start, hashes)) = rust_raw_string_prefix(text, idx) {
        return Some(
            find_raw_string_close(text, content_start, hashes)
                .map_or(text.len(), |(_, after_end)| after_end),
        );
    }
    match bytes.get(idx)? {
        b'"' => Some(closing_double_quote(text, idx + 1).map_or(text.len(), |close| close + 1)),
        b'\'' => closing_single_quote_on_line(text, idx + 1, language).map(|close| close + 1),
        _ => None,
    }
}

/// Language-aware string scanner: finds double-quoted strings (and Rust raw
/// strings) plus language-specific single-quoted literals. For Python,
/// prefixed, triple-quoted, and f-string literals (with nested expression
/// quotes) are masked as one span. Unterminated strings extend to the end of
/// the span (fail closed). Rust lifetimes are never string spans.
pub(super) fn find_string_spans(text: &str, language: AnchorLanguage) -> Vec<StringSpan> {
    let mut spans = scan_string_spans(text, language);
    // The scanners step over a closing quote that an unterminated literal does
    // not have, and may stop inside a character.
    for span in &mut spans {
        while !text.is_char_boundary(span.content_end) {
            span.content_end += 1;
        }
    }
    spans
}

pub(super) fn scan_string_spans(text: &str, language: AnchorLanguage) -> Vec<StringSpan> {
    if let AnchorLanguage::Other(family) = language {
        return lexical::string_spans(family, text)
            .into_iter()
            .map(|span| StringSpan {
                content_start: span.content_start,
                content_end: span.content_end,
                quote: span.quote,
            })
            .collect();
    }
    if language == AnchorLanguage::Go {
        return lex_go(text)
            .strings
            .into_iter()
            .map(|span| StringSpan {
                content_start: span.content_start,
                content_end: span.content_end,
                quote: span.quote,
            })
            .collect();
    }
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    let mut js_tracker = JsLexTracker::new();
    while i < bytes.len() {
        if language == AnchorLanguage::JavaScript {
            match bytes[i] {
                b'"' | b'\'' => {
                    let content_start = i + 1;
                    let close = if bytes[i] == b'"' {
                        closing_js_double_quote(text, content_start)
                    } else {
                        closing_js_single_quote(text, content_start)
                    };
                    match close {
                        Some(content_end) => {
                            spans.push(StringSpan {
                                content_start,
                                content_end,
                                quote: bytes[i],
                            });
                            js_tracker.on_literal();
                            i = content_end + 1;
                        }
                        None => {
                            spans.push(StringSpan {
                                content_start,
                                content_end: bytes.len(),
                                quote: bytes[i],
                            });
                            break;
                        }
                    }
                }
                b'`' => {
                    let (content_end, after_end) = scan_js_template_span(text, i);
                    spans.push(StringSpan {
                        content_start: i + 1,
                        content_end,
                        quote: b'`',
                    });
                    js_tracker.on_literal();
                    if after_end >= bytes.len() {
                        break;
                    }
                    i = after_end;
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
                b'/' if js_tracker.regex_allowed() => {
                    if let Some(after_end) = scan_js_regex_literal(text, i) {
                        spans.push(StringSpan {
                            content_start: i + 1,
                            content_end: after_end,
                            quote: 0,
                        });
                        js_tracker.on_literal();
                        i = after_end;
                    } else {
                        i = js_tracker.consume_token(text, i);
                    }
                }
                _ => i = js_tracker.consume_token(text, i),
            }
            continue;
        }
        if language == AnchorLanguage::Python {
            if let Some(start) = python_string_start_at(text, i) {
                let (content_start, content_end, after_end) =
                    scan_python_string_literal(text, start);
                spans.push(StringSpan {
                    content_start,
                    content_end,
                    quote: start.quote,
                });
                if after_end >= bytes.len() {
                    break;
                }
                i = after_end;
                continue;
            }
            i = next_char_boundary(text, i);
            continue;
        }
        if let Some((content_start, hashes)) = rust_raw_string_prefix(text, i) {
            match find_raw_string_close(text, content_start, hashes) {
                Some((content_end, after_end)) => {
                    spans.push(StringSpan {
                        content_start,
                        content_end,
                        quote: b'"',
                    });
                    i = after_end;
                }
                None => {
                    spans.push(StringSpan {
                        content_start,
                        content_end: bytes.len(),
                        quote: b'"',
                    });
                    break;
                }
            }
            continue;
        }
        match bytes[i] {
            b'"' => {
                let content_start = i + 1;
                match closing_double_quote(text, content_start) {
                    Some(content_end) => {
                        spans.push(StringSpan {
                            content_start,
                            content_end,
                            quote: b'"',
                        });
                        i = content_end + 1;
                    }
                    None => {
                        spans.push(StringSpan {
                            content_start,
                            content_end: bytes.len(),
                            quote: b'"',
                        });
                        break;
                    }
                }
            }
            b'\'' => {
                let content_start = i + 1;
                if let Some(content_end) =
                    closing_single_quote_on_line(text, content_start, language)
                {
                    spans.push(StringSpan {
                        content_start,
                        content_end,
                        quote: b'\'',
                    });
                    i = content_end + 1;
                } else {
                    // Unpaired apostrophe or Rust lifetime: ordinary char.
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    spans
}
