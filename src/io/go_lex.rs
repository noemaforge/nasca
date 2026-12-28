//! Small shared Go lexical scanner used by the citation anchor scanners and
//! the Go discovery adapter.
//!
//! It recognizes exactly the Go lexical forms that matter for masking and
//! anchor scoping:
//!
//! - `//` line comments and `/* ... */` block comments (block comments may
//!   span lines);
//! - interpreted string literals `"..."` with backslash escapes (they cannot
//!   contain a newline);
//! - raw string literals `` `...` `` (no escapes, may span lines);
//! - rune literals `'x'`, `'\n'`, `'\u{...}'`.
//!
//! No full parser is involved: callers get the source with comments (and,
//! for [`GoLexed::masked`], string literals) blanked to spaces while every
//! byte offset and newline is preserved, plus the recorded string spans for
//! path extraction and anchor checks.

/// One Go string or rune literal found by [`lex_go`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GoString {
    /// Byte offset of the opening quote.
    pub start: usize,
    /// Byte offset just past the closing quote (or end of text when
    /// unterminated).
    pub end: usize,
    /// Byte offset of the first content byte.
    pub content_start: usize,
    /// Byte offset of the closing quote (or end of text).
    pub content_end: usize,
    /// Opening quote byte: `"`, `` ` `` or `'`.
    pub quote: u8,
}

impl GoString {
    /// The literal's content, without quotes.
    pub(crate) fn content<'a>(&self, source: &'a str) -> &'a str {
        source
            .get(self.content_start..self.content_end)
            .unwrap_or("")
    }
}

/// Result of lexing one Go source text.
#[derive(Debug, Clone)]
pub(crate) struct GoLexed {
    /// Source with comments blanked (strings intact), same length.
    pub no_comments: String,
    /// Source with comments and string/rune literals blanked (spaces and
    /// preserved newlines), same length.
    pub masked: String,
    /// String and rune literals in source order.
    pub strings: Vec<GoString>,
}

fn blank_range(bytes: &mut [u8], start: usize, end: usize) {
    let len = bytes.len();
    for byte in &mut bytes[start.min(len)..end.min(len)] {
        if *byte != b'\n' && *byte != b'\r' {
            *byte = b' ';
        }
    }
}

/// Closing byte index of the Go interpreted string whose content starts at
/// `content_start`, or `None` when it hits a newline or the end of text.
fn closing_interpreted_string(source: &str, content_start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = content_start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() {
                    return None;
                }
                i += 2;
            }
            b'\n' | b'\r' => return None,
            b'"' => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Closing byte index of the Go raw string whose content starts at
/// `content_start` (may span lines), or `None` when unterminated.
fn closing_raw_string(source: &str, content_start: usize) -> Option<usize> {
    source[content_start..]
        .find('`')
        .map(|offset| content_start + offset)
}

/// Closing byte index of the Go rune literal whose content starts at
/// `content_start`, or `None` when it is not closed on the same line.
fn closing_rune(source: &str, content_start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = content_start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() {
                    return None;
                }
                i += 2;
            }
            b'\n' | b'\r' => return None,
            b'\'' => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Skip a Go string or rune literal starting at `idx`, returning the byte
/// index just after it. Unterminated literals consume the rest of the text
/// (fail closed), except an unterminated rune, which is treated as an ordinary
/// character because Go has no lifetime-like apostrophe use.
pub(crate) fn skip_go_literal_at(source: &str, idx: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    match *bytes.get(idx)? {
        b'"' => {
            Some(closing_interpreted_string(source, idx + 1).map_or(bytes.len(), |close| close + 1))
        }
        b'`' => Some(closing_raw_string(source, idx + 1).map_or(bytes.len(), |close| close + 1)),
        b'\'' => closing_rune(source, idx + 1).map(|close| close + 1),
        _ => None,
    }
}

/// Parse a static Go string literal (interpreted or raw) at `idx`, returning
/// `(content, after_end)`.
///
/// Escapes are not decoded: route patterns are plain text in practice, and a
/// literal containing an escape is reported as its raw content rather than a
/// guessed decode. Rune literals are not string values.
pub(crate) fn go_string_literal_at(source: &str, idx: usize) -> Option<(&str, usize)> {
    let bytes = source.as_bytes();
    match *bytes.get(idx)? {
        b'"' => {
            let close = closing_interpreted_string(source, idx + 1)?;
            Some((&source[idx + 1..close], close + 1))
        }
        b'`' => {
            let close = closing_raw_string(source, idx + 1)?;
            Some((&source[idx + 1..close], close + 1))
        }
        _ => None,
    }
}

/// Lex `source` into comment-free and fully masked views plus string spans.
pub(crate) fn lex_go(source: &str) -> GoLexed {
    let bytes = source.as_bytes();
    let mut no_comments = bytes.to_vec();
    let mut masked = bytes.to_vec();
    let mut strings = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let start = i;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                blank_range(&mut no_comments, start, i);
                blank_range(&mut masked, start, i);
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
                blank_range(&mut no_comments, start, end);
                blank_range(&mut masked, start, end);
                i = end;
            }
            quote @ (b'"' | b'`' | b'\'') => {
                let Some(after_end) = skip_go_literal_at(source, i) else {
                    i += 1;
                    continue;
                };
                let content_start = i + 1;
                let content_end = after_end.saturating_sub(1).max(content_start);
                strings.push(GoString {
                    start: i,
                    end: after_end,
                    content_start,
                    content_end,
                    quote,
                });
                blank_range(&mut masked, i, after_end);
                i = after_end.max(i + 1);
            }
            _ => i += 1,
        }
    }
    GoLexed {
        no_comments: String::from_utf8(no_comments).expect("comment masking preserves UTF-8"),
        masked: String::from_utf8(masked).expect("literal masking preserves UTF-8"),
        strings,
    }
}

#[cfg(test)]
mod tests;
