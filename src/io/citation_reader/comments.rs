use super::*;
use std::ffi::OsStr;
use std::path::Path;

use crate::core::lexical::{self, Family};
use crate::io::go_lex::lex_go;

/// True when `path` is a Rust source file (`.rs`), selecting the Rust
/// comment-stripping rules (line-leading attribute preservation).
#[must_use]
pub fn is_rust_path(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("rs")
}

/// True when `path` is a JavaScript/TypeScript source file (`.js`, `.jsx`,
/// `.mjs`, `.cjs`, `.ts`, `.tsx`, `.mts`, `.cts`), selecting
/// [`AnchorLanguage::JavaScript`] and JS comment rules.
#[must_use]
pub fn is_javascript_path(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts")
    )
}

/// True when `path` is a Go source file (`.go`), selecting
/// [`AnchorLanguage::Go`] and Go comment rules.
#[must_use]
pub fn is_go_path(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("go")
}

/// True when `path` is a Python source file (`.py`, `.pyi`, `.pyw`),
/// selecting [`AnchorLanguage::Python`].
#[must_use]
pub fn is_python_path(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("py" | "pyi" | "pyw")
    )
}

/// Select the anchor lexer from a source path. Files without a dedicated
/// lexer use the rules of their language family
/// ([`crate::core::lexical::family_of`]).
#[must_use]
pub fn anchor_language(path: &Path) -> AnchorLanguage {
    if is_rust_path(path) {
        AnchorLanguage::Rust
    } else if is_javascript_path(path) {
        AnchorLanguage::JavaScript
    } else if is_go_path(path) {
        AnchorLanguage::Go
    } else if is_python_path(path) {
        AnchorLanguage::Python
    } else {
        let lower =
            |part: Option<&OsStr>| part.and_then(OsStr::to_str).map(str::to_ascii_lowercase);
        let (name, extension) = (lower(path.file_name()), lower(path.extension()));
        AnchorLanguage::Other(lexical::family_of(
            name.as_deref().map(lexical::name_stem),
            extension.as_deref(),
        ))
    }
}

/// Produce the comment-stripped, multiline-string-masked text used by rule 5
/// for an inclusive source span. Line positions are preserved. Invalid or
/// empty ranges produce an empty string.
///
/// This is also the lexical substrate for `verify-citations` symbol claims, so
/// identifiers in comments and string literals cannot count as code symbols.
#[must_use]
pub fn anchor_text_for_span(path: &Path, full_text: &str, start: u32, end: u32) -> String {
    let language = anchor_language(path);
    if language == AnchorLanguage::Go {
        if start == 0 || end < start {
            return String::new();
        }
        return go_anchor_text(full_text, start, end);
    }
    if language == AnchorLanguage::JavaScript {
        let stripped_full = js_strip_comments_preserve_len(full_text);
        let raw_lines: Vec<&str> = stripped_full.split('\n').collect();
        let first = (start as usize).saturating_sub(1);
        let last = (end as usize).min(raw_lines.len());
        if first >= last || start == 0 {
            return String::new();
        }
        let span_stripped = raw_lines[first..last]
            .iter()
            .map(|line| line.trim_end_matches('\r').trim_end())
            .collect::<Vec<_>>()
            .join("\n");
        let spans = find_string_spans(&stripped_full, AnchorLanguage::JavaScript);
        let mut line_starts = Vec::with_capacity(raw_lines.len());
        let mut offset = 0usize;
        for line in &raw_lines {
            line_starts.push(offset);
            offset += line.len() + 1;
        }
        let continuation_lines: Vec<bool> = (first..last)
            .map(|line_idx| {
                let line_start = *line_starts.get(line_idx).unwrap_or(&usize::MAX);
                spans
                    .iter()
                    .any(|span| span.content_start < line_start && line_start <= span.content_end)
            })
            .collect();
        let mut lines: Vec<&str> = span_stripped.split('\n').collect();
        for (idx, continuation) in continuation_lines.iter().enumerate() {
            if *continuation && idx < lines.len() {
                lines[idx] = "";
            }
        }
        return lines.join("\n");
    }

    if let AnchorLanguage::Other(family) = language {
        let lines = normalized_lines(full_text.as_bytes());
        if start == 0 || end < start || end as usize > lines.len() {
            return String::new();
        }
        return join_trimmed(&scan_file(family, &lines)[(start - 1) as usize..end as usize]);
    }

    let is_rust = language == AnchorLanguage::Rust;
    let masked_rust;
    let effective_full_text = if is_rust {
        masked_rust = mask_rust_block_comments_preserve_len(full_text);
        masked_rust.as_str()
    } else {
        full_text
    };
    let normalized = normalized_lines(effective_full_text.as_bytes());
    if start == 0 || end < start || end as usize > normalized.len() {
        return String::new();
    }
    let span_text = normalized[(start - 1) as usize..end as usize]
        .iter()
        .map(|line| String::from_utf8_lossy(line))
        .collect::<Vec<_>>()
        .join("\n");
    let stripped = strip_comments(&span_text, is_rust);
    if is_rust {
        let initial_state = string_line_state_before(effective_full_text, start);
        mask_multiline_raw_strings(&stripped, &span_text, initial_state)
    } else {
        let initial_state = python_line_state_before(full_text, start);
        mask_multiline_python_strings(&stripped, &span_text, initial_state)
    }
}

/// Attributes that say something about the values of what follows.
pub(super) const CONSTRAINT_ATTRIBUTES: [&str; 6] =
    ["serde", "validate", "garde", "schemars", "schema", "param"];

/// A Rust or Python file in which comments, strings of more than one line,
/// Python's triple-quoted strings and attributes other than
/// [`CONSTRAINT_ATTRIBUTES`] are blank. Other strings are kept in full, also
/// with a `#` or `//` inside. Lines stay where they are.
pub(crate) fn constraint_source(source: &str, language: AnchorLanguage) -> String {
    let rust = language == AnchorLanguage::Rust;
    let masked = if rust {
        mask_rust_block_comments_preserve_len(source)
    } else {
        source.to_owned()
    };
    let source = masked.as_str();
    let bytes = source.as_bytes();
    let line_end = |at: usize| source[at..].find('\n').map_or(source.len(), |end| at + end);
    let mut out = String::with_capacity(source.len());
    let mut at = 0;
    // What to leave out of a `cfg_attr`, from the last part to the first.
    let mut parts: Vec<(usize, usize)> = Vec::new();
    while at < bytes.len() {
        while parts.pop_if(|(start, _)| *start < at).is_some() {}
        let blank = if let Some((_, end)) = parts.pop_if(|(start, _)| *start == at) {
            Some(end)
        } else if rust && source[at..].starts_with("//") || !rust && bytes[at] == b'#' {
            Some(line_end(at))
        } else if rust && bytes[at] == b'#' {
            rust_attribute(source, at).and_then(|(name, end)| {
                if name == "cfg_attr"
                    && let Some(end) = end
                {
                    parts = conditional_parts(source, at, end);
                }
                let end = end.unwrap_or_else(|| line_end(at));
                if !parts.is_empty() {
                    return None;
                }
                (!CONSTRAINT_ATTRIBUTES.contains(&name)).then_some(end)
            })
        } else if let Some(end) = skip_string_literal_at(source, at, language) {
            let mut end = end.clamp(at + 1, source.len());
            while !source.is_char_boundary(end) {
                end += 1;
            }
            let literal = &source[at..end];
            // A docstring on one line is no value, but `Field(pattern=r"""^a$""")` is.
            let triple = !rust
                && (literal.contains("\"\"\"") || literal.contains("'''"))
                && !out.trim_end().ends_with(['=', '(', ',', '[']);
            if !triple && !literal.contains('\n') {
                out.push_str(literal);
                at = end;
                continue;
            }
            Some(end)
        } else {
            None
        };
        if let Some(end) = blank {
            out.extend(
                source[at..end]
                    .chars()
                    .map(|c| if c == '\n' { '\n' } else { ' ' }),
            );
            at = end;
        } else {
            let end = next_char_boundary(source, at);
            out.push_str(&source[at..end]);
            at = end;
        }
    }
    out
}

/// What is not one of [`CONSTRAINT_ATTRIBUTES`] in the `#[cfg_attr(...)]` from
/// `start` to `end`, from the last part to the first, so that
/// `cfg_attr(feature = "x", serde(rename = "f"))` reads as `serde(rename = "f")`.
/// Empty when nothing in it is.
pub(super) fn conditional_parts(source: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    // Behind the `#[`, which stays, and before the `]`.
    let Some(open) = source[start..end].find('[') else {
        return Vec::new();
    };
    let mut from = start + open + 1;
    let last = end - usize::from(source[..end].ends_with(']'));
    let mut at = from;
    let mut parts = Vec::new();
    while at < last {
        if let Some(next) = skip_string_literal_at(source, at, AnchorLanguage::Rust) {
            at = next.max(next_char_boundary(source, at));
            continue;
        }
        if let Some(next) = line_comment_end(source, at) {
            at = next;
            continue;
        }
        let length = source[at..last].find(|c| !word(c)).unwrap_or(last - at);
        if length == 0 {
            at = next_char_boundary(source, at);
            continue;
        }
        let name = &source[at..at + length];
        let call = source[at + length..last].trim_start().starts_with('(');
        if !call || !CONSTRAINT_ATTRIBUTES.contains(&name) {
            at += length;
            continue;
        }
        if from < at {
            parts.push((from, at));
        }
        at += length;
        let mut depth = 0_usize;
        while at < last {
            if let Some(next) = skip_string_literal_at(source, at, AnchorLanguage::Rust) {
                at = next.max(next_char_boundary(source, at));
                continue;
            }
            if let Some(next) = line_comment_end(source, at) {
                at = next;
                continue;
            }
            match source.as_bytes()[at] {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            let closed = source.as_bytes()[at] == b')' && depth == 0;
            at = next_char_boundary(source, at);
            if closed {
                break;
            }
        }
        from = at;
    }
    if parts.is_empty() {
        return parts;
    }
    if from < last {
        parts.push((from, last));
    }
    parts.reverse();
    parts
}

/// The end of the line when a `//` comment starts at `at`.
pub(super) fn line_comment_end(source: &str, at: usize) -> Option<usize> {
    let rest = source[at..].strip_prefix("//")?;
    Some(rest.find('\n').map_or(source.len(), |end| at + 2 + end))
}

/// The name of the attribute at `at` and where it ends, if it does.
pub(super) fn rust_attribute(source: &str, at: usize) -> Option<(&str, Option<usize>)> {
    let inner = source[at + 1..].strip_prefix('!').is_some();
    let open = at + 1 + usize::from(inner);
    let body = source[open..].strip_prefix('[')?.trim_start();
    let name = &body[..body
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(body.len())];
    let mut depth = 0_usize;
    let mut next = open;
    while next < source.len() {
        if let Some(end) = skip_string_literal_at(source, next, AnchorLanguage::Rust) {
            next = end.max(next + 1);
            continue;
        }
        if let Some(end) = line_comment_end(source, next) {
            next = end;
            continue;
        }
        match source.as_bytes()[next] {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some((name, Some(next + 1)));
                }
            }
            _ => {}
        }
        next = next_char_boundary(source, next);
    }
    Some((name, None))
}

/// The lines of a whole file under its family's rules. Comments and strings can
/// open above a span and end below it, so a span is never scanned alone.
pub(super) fn scan_file(family: Family, lines: &[impl AsRef<[u8]>]) -> Vec<String> {
    let lines: Vec<_> = lines
        .iter()
        .map(|line| String::from_utf8_lossy(line.as_ref()))
        .collect();
    let lines: Vec<&str> = lines.iter().map(AsRef::as_ref).collect();
    lexical::scan_text(family, &lines)
}

pub(super) fn join_trimmed(lines: &[String]) -> String {
    lines
        .iter()
        .map(|line| line.trim_end())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Blank Rust `/* ... */` block comments (including nested ones) while
/// preserving byte length and line positions. String, raw-string, and char
/// literals and `//` line comments are skipped so comment markers inside them
/// are not treated as block-comment delimiters. Unterminated block comments
/// mask through the end of the text (fail closed).
pub(super) fn mask_rust_block_comments_preserve_len(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let end = rust_block_comment_end(source, i).unwrap_or(bytes.len());
            for byte in &mut out[i..end] {
                if *byte != b'\n' && *byte != b'\r' {
                    *byte = b' ';
                }
            }
            i = end;
            continue;
        }
        if let Some(after) = skip_string_literal_at(source, i, AnchorLanguage::Rust) {
            i = after.max(i + 1);
            continue;
        }
        i = next_char_boundary(source, i);
    }
    String::from_utf8(out).unwrap_or_else(|_| source.to_owned())
}

/// Strip comments using the lexical rules of `language`.
///
/// Rust and Python keep the fail-closed line cutting documented on
/// [`strip_comments`]. JavaScript strips `//` and `/* ... */` comments outside
/// single/double/template/regex literals, preserving line positions. Other
/// files use their family's rules ([`crate::core::lexical::scan_text`]).
#[must_use]
pub fn strip_comments_in(source: &str, language: AnchorLanguage) -> String {
    match language {
        AnchorLanguage::Rust => strip_comments(source, true),
        AnchorLanguage::Python => strip_comments(source, false),
        AnchorLanguage::Other(family) => join_trimmed(&lexical::scan_text(
            family,
            &source.lines().collect::<Vec<_>>(),
        )),
        AnchorLanguage::JavaScript => {
            let masked = js_strip_comments_preserve_len(source);
            masked
                .lines()
                .map(|line| line.trim_end())
                .collect::<Vec<_>>()
                .join("\n")
        }
        AnchorLanguage::Go => {
            let masked = lex_go(source).no_comments;
            masked
                .lines()
                .map(|line| line.trim_end())
                .collect::<Vec<_>>()
                .join("\n")
        }
    }
}

/// Strip `//` and `#` line comments from source text (rule 4), so identifiers
/// mentioned only in comments never pass anchor checks.
///
/// # Minimal fail-closed design
///
/// Comment text must never survive to anchor checks; over-stripping code or
/// string literals is acceptable and deliberate. There is no string, char,
/// lifetime or raw-string state machine. Each line is cut at the **earliest**
/// occurrence of `//` or `#`, with exactly one narrowly justified exception:
///
/// - **Rust (`.rs`, `is_rust = true`) line-leading `serde` attributes:** a
///   `#[serde(...)]` or `#![serde(...)]` that starts at line start (after
///   optional whitespace) and is bracket-balanced on the line is preserved,
///   respecting double-quoted strings inside the attribute so
///   `#[serde(rename = "foo")]` and `#[serde(rename = "a]b")]` survive as
///   anchor evidence (blueprint §5 accepts `#[serde(rename = "<name>")]` as
///   attribute anchor evidence). Outside those strings, any comment marker
///   (`//`, `/*`, `#`) disqualifies the line, so `#[serde( // comment )]`
///   cannot smuggle comment text inside a preserved attribute; the line is
///   then cut at its leading `#`. After the closing `]`, scanning continues
///   and the line is cut at any later `//` or `#`. Unbalanced attributes
///   (e.g. a multi-line `#[serde(`) are not preserved and are stripped at
///   their `#`. Non-`serde` attributes (`#[doc = "..."]`, `#[allow(...)]`,
///   `#[derive(...)]`) are stripped like comments, so doc text never passes
///   as an anchor.
/// - **Everything else** — `.rs` outside a line-leading `serde` attribute,
///   and Python files — is cut at the earliest `//` or `#` unconditionally.
///   Other languages do not use this function; see [`strip_comments_in`].
///
/// Consequences, all in the fail-closed (over-stripping) direction:
///
/// - Comment markers inside string/char/raw-string literals truncate the
///   line: `"https://x"`, `r#"…"#`, `"a # b"`, `'#'` keep only the text
///   before the marker. A line ending in an unterminated quote can never hide
///   a later comment.
/// - Python `//` floor division truncates like a Rust comment.
/// - Rust `#` anywhere but a balanced line-leading `serde` attribute
///   (including other attributes, `#[...]` mid-line, raw strings, and Python
///   comments that start with `#[` or `#!`) is stripped.
/// - The kept prefix of a cut line has its trailing whitespace trimmed.
/// - Output preserves line positions: one line per input line, joined with
///   `\n`; fully commented lines become empty lines.
///
/// Callers should pass `is_rust_path(path)` for the cited file.
#[must_use]
pub fn strip_comments(source: &str, is_rust: bool) -> String {
    source
        .lines()
        .map(|line| strip_line(line, is_rust))
        .collect::<Vec<_>>()
        .join("\n")
}

/// String-literal line state used by the multiline raw-string mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LineStringState {
    /// Outside any string literal.
    Code,
    /// Inside a multiline normal (double-quoted) string.
    DoubleQuoted,
    /// Inside a multiline raw string with this many `#` delimiters.
    Raw(usize),
}

/// Mask lines that are inside or continue a multiline Rust raw (or normal
/// double-quoted) string on top of the fail-closed [`strip_comments`] output.
///
/// The reviewed line stripper cuts at `#` (so `r#"..."#` is already truncated
/// fail-closed), but continuation lines of a multiline string could otherwise
/// survive as apparent code. This line-state scanner runs over the original
/// span lines — seeded with the state computed from the full file lines before
/// the span — and blanks every continuation line until the matching closer (or
/// the end of the span). Over-masking is deliberate and fail-closed.
pub(super) fn mask_multiline_raw_strings(
    stripped: &str,
    original: &str,
    initial_state: LineStringState,
) -> String {
    let original_lines: Vec<&str> = original.lines().collect();
    let stripped_lines: Vec<&str> = stripped.lines().collect();
    let mut state = initial_state;
    let mut out = Vec::with_capacity(stripped_lines.len());
    for (idx, line) in stripped_lines.iter().enumerate() {
        let original_line = original_lines.get(idx).copied().unwrap_or("");
        let (new_state, masked) = scan_string_line_state(original_line, state);
        state = new_state;
        if masked {
            out.push(String::new());
        } else {
            out.push((*line).to_owned());
        }
    }
    out.join("\n")
}

/// Compute the string-literal state entering 1-based `start_line` of
/// `full_text` by scanning every full-file line before the cited span, so a
/// citation that starts inside a multiline raw or double-quoted string is
/// still masked.
pub(super) fn string_line_state_before(full_text: &str, start_line: u32) -> LineStringState {
    let mut state = LineStringState::Code;
    let lines_before = start_line.saturating_sub(1) as usize;
    for line in full_text.lines().take(lines_before) {
        state = scan_string_line_state(line, state).0;
    }
    state
}

/// Advance the string-literal state across one original (unstripped) line and
/// report whether the line is string content that must be masked.
///
/// Normal double-quoted strings and Rust char literals are skipped (honoring
/// escapes) before raw-string prefixes are considered, and raw prefixes are
/// only accepted at identifier token boundaries, so a `r"` inside `"foo r"`
/// cannot hide a real `r#"` opener on the same line. `//` comments outside
/// strings end the scan.
pub(super) fn scan_string_line_state(
    line: &str,
    entering: LineStringState,
) -> (LineStringState, bool) {
    let mut masked = false;
    let mut start = 0;
    match entering {
        LineStringState::Code => {}
        LineStringState::DoubleQuoted => {
            masked = true;
            match closing_double_quote(line, 0) {
                Some(close) => start = close + 1,
                None => return (LineStringState::DoubleQuoted, true),
            }
        }
        LineStringState::Raw(hashes) => {
            masked = true;
            match find_raw_string_close(line, 0, hashes) {
                Some((_, after_end)) => start = after_end,
                None => return (LineStringState::Raw(hashes), true),
            }
        }
    }
    (scan_code_segment(&line[start..]), masked)
}

/// Scan a code segment (not starting inside a string literal) for string
/// literals and `//` comments, returning the string state at the segment end.
pub(super) fn scan_code_segment(segment: &str) -> LineStringState {
    let bytes = segment.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => return LineStringState::Code,
            b'"' => match closing_double_quote(segment, i + 1) {
                Some(close) => i = close + 1,
                None => return LineStringState::DoubleQuoted,
            },
            b'\'' => match closing_single_quote_on_line(segment, i + 1, AnchorLanguage::Rust) {
                Some(close) => i = close + 1,
                None => i = next_char_boundary(segment, i),
            },
            _ => {
                if let Some((content_start, hashes)) = rust_raw_string_prefix(segment, i)
                    && left_ident_boundary(segment, i)
                {
                    match find_raw_string_close(segment, content_start, hashes) {
                        Some((_, after_end)) => i = after_end,
                        None => return LineStringState::Raw(hashes),
                    }
                } else {
                    i = next_char_boundary(segment, i);
                }
            }
        }
    }
    LineStringState::Code
}

/// Python string-literal line state used by the multiline string mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PythonStringState {
    /// Outside any string literal.
    Code,
    /// Inside a triple-quoted string with this quote byte (`"` or `'`).
    Triple(u8),
    /// Inside a same-line quoted string continued by a trailing backslash
    /// (or otherwise unterminated) with this quote byte.
    Single(u8),
}

/// Mask lines that are inside or continue a multiline Python string on top of
/// the fail-closed [`strip_comments`] output. Tracks triple-quoted strings
/// (`"""..."""`, `'''...'''`, including docstrings) and backslash-continued
/// single/double-quoted strings, seeded with state computed from the full file
/// lines before the span. Continuation/content/closing lines (and opener lines
/// of unclosed multiline strings) are blanked fail-closed.
pub(super) fn mask_multiline_python_strings(
    stripped: &str,
    original: &str,
    initial_state: PythonStringState,
) -> String {
    let original_lines: Vec<&str> = original.lines().collect();
    let stripped_lines: Vec<&str> = stripped.lines().collect();
    let mut state = initial_state;
    let mut out = Vec::with_capacity(stripped_lines.len());
    for (idx, line) in stripped_lines.iter().enumerate() {
        let original_line = original_lines.get(idx).copied().unwrap_or("");
        let (new_state, masked) = scan_python_string_line_state(original_line, state);
        state = new_state;
        if masked {
            out.push(String::new());
        } else {
            out.push((*line).to_owned());
        }
    }
    out.join("\n")
}

/// Compute the Python string-literal state entering 1-based `start_line` of
/// `full_text` by scanning every full-file line before the cited span.
pub(super) fn python_line_state_before(full_text: &str, start_line: u32) -> PythonStringState {
    let mut state = PythonStringState::Code;
    let lines_before = start_line.saturating_sub(1) as usize;
    for line in full_text.lines().take(lines_before) {
        state = scan_python_string_line_state(line, state).0;
    }
    state
}

/// Advance the Python string-literal state across one original (unstripped)
/// line and report whether the line must be masked.
pub(super) fn scan_python_string_line_state(
    line: &str,
    entering: PythonStringState,
) -> (PythonStringState, bool) {
    match entering {
        PythonStringState::Code => {
            let state = scan_python_code_segment(line);
            let masked = state != PythonStringState::Code;
            (state, masked)
        }
        PythonStringState::Triple(quote) => match find_python_triple_close(line, quote) {
            Some(after) => (scan_python_code_segment(&line[after..]), true),
            None => (PythonStringState::Triple(quote), true),
        },
        PythonStringState::Single(quote) => match find_python_quote_close(line, quote) {
            Some(after) => (scan_python_code_segment(&line[after..]), true),
            None => (PythonStringState::Single(quote), true),
        },
    }
}

/// Scan a Python code segment (not starting inside a string literal) for
/// string literals and `#` comments, returning the string state at the end.
pub(super) fn scan_python_code_segment(segment: &str) -> PythonStringState {
    let bytes = segment.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'#' => return PythonStringState::Code,
            quote @ (b'"' | b'\'') => {
                if bytes.get(i + 1) == Some(&quote) && bytes.get(i + 2) == Some(&quote) {
                    match closing_python_triple_quote_on_line(segment, i + 3, quote) {
                        Some(close) => i = close + 3,
                        None => return PythonStringState::Triple(quote),
                    }
                } else {
                    match closing_python_quote_on_line(segment, i + 1, quote) {
                        Some(close) => i = close + 1,
                        None => return PythonStringState::Single(quote),
                    }
                }
            }
            _ => i = next_char_boundary(segment, i),
        }
    }
    PythonStringState::Code
}

/// Closing triple-quote index on the same line as `content_start`, honoring
/// backslash escapes; `None` if the triple string continues past this line.
pub(super) fn closing_python_triple_quote_on_line(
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
            byte if byte == quote => {
                if bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote) {
                    return Some(j);
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    None
}

/// Index just after the closing triple quote on a continuation line, or `None`.
pub(super) fn find_python_triple_close(line: &str, quote: u8) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut j = 0;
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
                    return Some(j + 3);
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    None
}

/// Index just after the closing quote on a continued single/double-quoted
/// string line, or `None` if it continues.
pub(super) fn find_python_quote_close(line: &str, quote: u8) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut j = 0;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            byte if byte == quote => return Some(j + 1),
            _ => j += 1,
        }
    }
    None
}

/// Strip the first comment marker from a single line; see [`strip_comments`].
pub(super) fn strip_line(line: &str, is_rust: bool) -> &str {
    if is_rust {
        let trimmed = line.trim_start();
        let leading = line.len() - trimmed.len();
        if let Some(attr_len) = rust_attribute_len(trimmed) {
            let after = &line[leading + attr_len..];
            let rest_len = earliest_marker(after).unwrap_or(after.len());
            return line[..leading + attr_len + rest_len].trim_ascii_end();
        }
    }
    match earliest_marker(line) {
        Some(cut) => line[..cut].trim_ascii_end(),
        None => line,
    }
}

/// Byte index of the earliest `//` or `#` in `text`, if any.
pub(super) fn earliest_marker(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'#' => return Some(i),
            b'/' if bytes.get(i + 1) == Some(&b'/') => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Byte length of a bracket-balanced Rust `serde` attribute (`#[serde(...)]`
/// or `#![serde(...)]`) at the very start of `text`, or `None` otherwise.
///
/// Returns `None` when `text` does not start with a `serde` attribute, when
/// the attribute is not closed on this line, when a double-quoted string
/// inside it is unterminated, or when any comment marker (`//`, `/*`, `#`)
/// appears outside a double-quoted string — all of which make the caller
/// strip at the leading `#` (fail closed).
///
/// Double-quoted strings inside the attribute are skipped (honoring `\`
/// escapes) so `]` or markers inside `#[serde(rename = "a]b")]` do not close
/// the attribute early. Only `serde` attributes are preserved: non-`serde`
/// attributes (`#[doc = "..."]`, `#[allow(...)]`, `#[derive(...)]`) are
/// treated like comments so their text cannot pass as an anchor.
pub(super) fn rust_attribute_len(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = if bytes.starts_with(b"#[serde(") {
        b"#[serde(".len()
    } else if bytes.starts_with(b"#![serde(") {
        b"#![serde(".len()
    } else {
        return None;
    };
    let mut depth = 1usize;
    let mut in_string = false;
    while i < bytes.len() {
        let byte = bytes[i];
        if in_string {
            if byte == b'\\' {
                i += 2;
                continue;
            }
            if byte == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            // Any comment marker outside a string disqualifies the attribute.
            b'#' => return None,
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => return None,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}
