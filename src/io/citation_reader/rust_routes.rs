use super::*;
use std::collections::{HashMap, HashSet};

/// One operand of a Rust route path expression.
pub(super) enum RustPathPart {
    /// A string value visible in the span (a literal or a resolved constant).
    Literal(String),
    /// A constant path whose value is not visible in the span.
    Opaque,
}

/// First comma at bracket depth zero in `[start, end)`, skipping strings.
pub(super) fn first_top_level_comma(
    text: &str,
    start: usize,
    end: usize,
    language: AnchorLanguage,
) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < end {
        if let Some(after) = skip_string_literal_at(text, i, language) {
            i = after.min(end);
            continue;
        }
        if language == AnchorLanguage::Rust
            && bytes[i] == b'/'
            && matches!(bytes.get(i + 1), Some(b'/' | b'*'))
        {
            i = skip_rust_trivia(text, i, end);
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => return Some(i),
            _ => {}
        }
        i = next_char_boundary(text, i);
    }
    None
}

/// Split `[start, end)` on top-level commas, skipping strings.
pub(super) fn split_top_level_commas(
    text: &str,
    start: usize,
    end: usize,
    language: AnchorLanguage,
) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut item = start;
    let mut from = start;
    while let Some(comma) = first_top_level_comma(text, from, end, language) {
        ranges.push((item, comma));
        item = comma + 1;
        from = comma + 1;
    }
    ranges.push((item, end));
    ranges
}

/// End of the Rust block comment starting at `idx` (`/*`), honoring nesting.
pub(super) fn rust_block_comment_end(text: &str, idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = idx;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth = depth.checked_sub(1)?;
            i += 2;
            if depth == 0 {
                return Some(i);
            }
            continue;
        }
        i += 1;
    }
    None
}

/// Skip Rust whitespace and comments at `pos`, bounded by `end`.
pub(super) fn skip_rust_trivia(text: &str, pos: usize, end: usize) -> usize {
    let bytes = text.as_bytes();
    let mut i = pos;
    loop {
        while i < end && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < end && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < end && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < end && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            match rust_block_comment_end(text, i) {
                Some(after) => {
                    i = after.min(end);
                    continue;
                }
                None => return end,
            }
        }
        return i;
    }
}

/// Trim Rust whitespace and comments from both ends of `[start, end)`.
pub(super) fn trim_rust_trivia_range(text: &str, start: usize, end: usize) -> (usize, usize) {
    let mut first = None;
    let mut last_end = start;
    let mut i = start;
    while i < end {
        if let Some(after) = skip_string_literal_at(text, i, AnchorLanguage::Rust) {
            let after = after.min(end);
            first.get_or_insert(i);
            i = after;
            last_end = i;
            continue;
        }
        let next = skip_rust_trivia(text, i, end);
        if next >= end {
            break;
        }
        first.get_or_insert(next);
        if next > i {
            // Re-examine the first non-trivia byte: after a comment it may be
            // a string opener (or closer) that must go through the string
            // branch, never through the single-byte advance.
            i = next;
            continue;
        }
        i = next_char_boundary(text, i);
        last_end = i;
    }
    (first.unwrap_or(end), last_end)
}

/// Parse a Rust identifier at `pos`, unwrapping a raw identifier (`r#type`
/// is the identifier `type`). Returns the logical name and the offset after
/// the spelling.
pub(super) fn rust_ident_at(text: &str, pos: usize, end: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    if pos >= end || !is_ident_byte(bytes[pos]) || bytes[pos].is_ascii_digit() {
        return None;
    }
    let mut ident_end = pos;
    while ident_end < end && is_ident_byte(bytes[ident_end]) {
        ident_end += 1;
    }
    if &text[pos..ident_end] == "r" && bytes.get(ident_end) == Some(&b'#') {
        let raw_start = ident_end + 1;
        if raw_start < end && is_ident_byte(bytes[raw_start]) && !bytes[raw_start].is_ascii_digit()
        {
            let mut raw_end = raw_start;
            while raw_end < end && is_ident_byte(bytes[raw_end]) {
                raw_end += 1;
            }
            return Some((text[raw_start..raw_end].to_owned(), raw_end));
        }
    }
    Some((text[pos..ident_end].to_owned(), ident_end))
}

/// Decode the escapes of a non-raw Rust string literal body, mirroring the
/// adapter's string folding. Returns `None` for an invalid escape sequence.
pub(super) fn rust_unescape_string(content: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = content.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next()? {
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '0' => out.push('\0'),
            '\n' => {
                let rest: String = chars.as_str().chars().collect();
                let trimmed = rest.trim_start_matches([' ', '\t']);
                let skipped = rest.len() - trimmed.len();
                for _ in 0..skipped {
                    chars.next();
                }
            }
            'u' => {
                if chars.next()? != '{' {
                    return None;
                }
                let mut value = 0u32;
                let mut digits = 0usize;
                loop {
                    let ch = chars.next()?;
                    if ch == '}' {
                        break;
                    }
                    value = value.checked_mul(16)?.checked_add(ch.to_digit(16)?)?;
                    digits += 1;
                }
                if digits == 0 {
                    return None;
                }
                out.push(char::from_u32(value)?);
            }
            'x' => {
                let high = chars.next()?.to_digit(16)?;
                let low = chars.next()?.to_digit(16)?;
                out.push(char::from_u32(high * 16 + low)?);
            }
            other => out.push(other),
        }
    }
    Some(out)
}

/// Value of the Rust string literal at `start` whose raw content is
/// `content`: raw strings keep their content, normal strings decode escapes.
pub(super) fn rust_literal_value(text: &str, start: usize, content: &str) -> Option<String> {
    if rust_raw_string_prefix(text, start).is_some() {
        return Some(content.to_owned());
    }
    rust_unescape_string(content)
}

/// Strip balanced parentheses enclosing the whole `[start, end)` range.
pub(super) fn strip_enclosing_parens(text: &str, start: usize, end: usize) -> (usize, usize) {
    let mut start = start;
    let mut end = end;
    while text.as_bytes().get(start) == Some(&b'(') {
        let Some(close) = matching_paren(text, start, AnchorLanguage::Rust) else {
            break;
        };
        if close + 1 != end {
            break;
        }
        (start, end) = trim_rust_trivia_range(text, start + 1, close);
    }
    (start, end)
}

/// Parse a Rust path (`MCP_PATH`, `crate::api::PATH`, `::x::Y`, `r#type`) at
/// `[start, end)`, returning its segments and the offset after the path.
pub(super) fn rust_anchor_const_path(
    text: &str,
    start: usize,
    end: usize,
) -> Option<(Vec<String>, usize)> {
    let bytes = text.as_bytes();
    let mut pos = skip_rust_trivia(text, start, end);
    if bytes.get(pos) == Some(&b':') && bytes.get(pos + 1) == Some(&b':') {
        pos += 2;
    }
    let mut segments = Vec::new();
    loop {
        pos = skip_rust_trivia(text, pos, end);
        let (segment, ident_end) = rust_ident_at(text, pos, end)?;
        segments.push(segment);
        pos = skip_rust_trivia(text, ident_end, end);
        if pos + 1 < end && bytes[pos] == b':' && bytes[pos + 1] == b':' {
            pos += 2;
            continue;
        }
        return Some((segments, pos));
    }
}

/// Fold a Rust compile-time string expression made only of string literals,
/// enclosing parentheses and `concat!(...)` (the forms `concat!` accepts).
pub(super) fn rust_literal_expr(text: &str, start: usize, end: usize) -> Option<String> {
    let (start, end) = trim_rust_trivia_range(text, start, end);
    if start >= end {
        return None;
    }
    let (start, end) = strip_enclosing_parens(text, start, end);
    if start >= end {
        return None;
    }
    if let Some((content, after)) = string_literal_at(text, start, AnchorLanguage::Rust)
        && after == end
    {
        return rust_literal_value(text, start, content);
    }
    let (segments, after) = rust_anchor_const_path(text, start, end)?;
    if segments.len() != 1 || segments[0] != "concat" {
        return None;
    }
    let bytes = text.as_bytes();
    let mut bang = after;
    while bang < end && bytes[bang].is_ascii_whitespace() {
        bang += 1;
    }
    if bytes.get(bang) != Some(&b'!') {
        return None;
    }
    let mut open = bang + 1;
    while open < end && bytes[open].is_ascii_whitespace() {
        open += 1;
    }
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let close = matching_paren(text, open, AnchorLanguage::Rust)?;
    if close + 1 != end {
        return None;
    }
    let mut value = String::new();
    for (part_start, part_end) in
        split_top_level_commas(text, open + 1, close, AnchorLanguage::Rust)
    {
        let (part_start, part_end) = trim_rust_trivia_range(text, part_start, part_end);
        if part_start >= part_end {
            continue;
        }
        value.push_str(&rust_literal_expr(text, part_start, part_end)?);
    }
    Some(value)
}

/// Collect `const`/`static` string declarations visible in `text`.
///
/// Only declarations whose initializer folds to a literal string are
/// recorded; a name declared twice with different values is dropped as
/// ambiguous. `static mut` is never recorded: its value can change.
pub(super) fn rust_visible_consts(text: &str) -> HashMap<String, String> {
    let mut consts: HashMap<String, String> = HashMap::new();
    let mut ambiguous: HashSet<String> = HashSet::new();
    let bytes = text.as_bytes();
    let mut prev: Option<u8> = None;
    let mut i = 0usize;
    while i < text.len() {
        if let Some(after) = skip_string_literal_at(text, i, AnchorLanguage::Rust) {
            prev = Some(b'"');
            i = after;
            continue;
        }
        // Comments are not live code: a declaration mentioned only in a
        // comment must not shadow the real binding (the adapter skips them
        // too).
        if bytes[i] == b'/' && matches!(bytes.get(i + 1), Some(b'/' | b'*')) {
            i = skip_rust_trivia(text, i, text.len());
            prev = Some(b' ');
            continue;
        }
        // A raw identifier is one token and never a keyword (`r#const`).
        if bytes[i] == b'r'
            && bytes.get(i + 1) == Some(&b'#')
            && bytes.get(i + 2).is_some_and(|byte| is_ident_byte(*byte))
        {
            i += 2;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            prev = Some(b'x');
            continue;
        }
        if !is_ident_byte(bytes[i]) {
            prev = Some(bytes[i]);
            i = next_char_boundary(text, i);
            continue;
        }
        let word_start = i;
        while i < bytes.len() && is_ident_byte(bytes[i]) {
            i += 1;
        }
        let word = &text[word_start..i];
        if (word == "const" || word == "static")
            && !matches!(prev, Some(b'<' | b','))
            && let Some((name, value)) = rust_const_declaration(text, i)
        {
            match consts.get(&name) {
                Some(existing) if *existing != value => {
                    ambiguous.insert(name);
                }
                Some(_) => {}
                None => {
                    consts.insert(name, value);
                }
            }
        }
        prev = Some(bytes[i - 1]);
    }
    for name in ambiguous {
        consts.remove(&name);
    }
    consts
}

/// Parse `[mut] NAME: Type = <literal expr>;` after a `const`/`static`
/// keyword, returning the name and folded string value.
pub(super) fn rust_const_declaration(text: &str, keyword_end: usize) -> Option<(String, String)> {
    let bytes = text.as_bytes();
    let mut pos = skip_rust_trivia(text, keyword_end, bytes.len());
    // `static mut` can be reassigned: never a stable string value.
    if text[pos..].starts_with("mut")
        && text[pos + 3..]
            .chars()
            .next()
            .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'))
    {
        return None;
    }
    let (name, name_end) = rust_ident_at(text, pos, bytes.len())?;
    pos = name_end;
    // Type annotation up to the initializer `=`.
    let mut depth = 0usize;
    let mut eq = None;
    while pos < bytes.len() {
        if bytes[pos] == b'/' && matches!(bytes.get(pos + 1), Some(b'/' | b'*')) {
            pos = skip_rust_trivia(text, pos, bytes.len());
            continue;
        }
        match bytes[pos] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'}' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            b';' if depth == 0 => return None,
            b'=' if depth == 0 => {
                let prev = if pos > 0 { bytes[pos - 1] } else { 0 };
                let next = bytes.get(pos + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>') && next != b'=' && next != b'>' {
                    eq = Some(pos);
                    break;
                }
            }
            _ => {}
        }
        pos = next_char_boundary(text, pos);
    }
    let eq = eq?;
    let expr_start = eq + 1;
    let mut j = expr_start;
    let mut depth = 0usize;
    while j < bytes.len() {
        if bytes[j] == b'/' && matches!(bytes.get(j + 1), Some(b'/' | b'*')) {
            j = skip_rust_trivia(text, j, bytes.len());
            continue;
        }
        match bytes[j] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'}' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            b';' if depth == 0 => {
                let value = rust_literal_expr(text, expr_start, j)?;
                return Some((name, value));
            }
            _ => {}
        }
        j = next_char_boundary(text, j);
    }
    None
}

/// Parse the path argument of a Rust `.route(...)` declaration into operands.
pub(super) fn rust_path_parts(
    text: &str,
    start: usize,
    end: usize,
    consts: &HashMap<String, String>,
    parts: &mut Vec<RustPathPart>,
) -> bool {
    let (start, end) = trim_rust_trivia_range(text, start, end);
    if start >= end {
        return false;
    }
    let (start, end) = strip_enclosing_parens(text, start, end);
    if start >= end {
        return false;
    }
    if let Some((content, after)) = string_literal_at(text, start, AnchorLanguage::Rust)
        && after == end
    {
        let Some(value) = rust_literal_value(text, start, content) else {
            return false;
        };
        parts.push(RustPathPart::Literal(value));
        return true;
    }
    let Some((segments, after)) = rust_anchor_const_path(text, start, end) else {
        return false;
    };
    if after == end {
        let name = segments.last().expect("path has a segment");
        match consts.get(name) {
            Some(value) => parts.push(RustPathPart::Literal(value.clone())),
            None => parts.push(RustPathPart::Opaque),
        }
        return true;
    }
    // `concat!(...)`: only literal arguments are valid Rust.
    if segments.len() == 1 && segments[0] == "concat" {
        let bytes = text.as_bytes();
        let mut bang = after;
        while bang < end && bytes[bang].is_ascii_whitespace() {
            bang += 1;
        }
        let mut open = bang + 1;
        while open < end && bytes[open].is_ascii_whitespace() {
            open += 1;
        }
        if bytes.get(bang) == Some(&b'!')
            && bytes.get(open) == Some(&b'(')
            && let Some(close) = matching_paren(text, open, AnchorLanguage::Rust)
            && close + 1 == end
        {
            for (part_start, part_end) in
                split_top_level_commas(text, open + 1, close, AnchorLanguage::Rust)
            {
                let (part_start, part_end) = trim_rust_trivia_range(text, part_start, part_end);
                if part_start >= part_end {
                    continue;
                }
                let Some(value) = rust_literal_expr(text, part_start, part_end) else {
                    return false;
                };
                parts.push(RustPathPart::Literal(value));
            }
            return true;
        }
    }
    false
}

/// Whether `parts` is consistent with `expected`: literal chunks appear in
/// order and opaque operands stand for constants not visible in the span.
pub(super) fn rust_path_parts_match(parts: &[RustPathPart], expected: &str) -> bool {
    let mut pos = 0usize;
    let mut wildcard_since_literal = false;
    let mut last_was_wildcard = false;
    for (index, part) in parts.iter().enumerate() {
        let last = index + 1 == parts.len();
        match part {
            RustPathPart::Opaque => {
                wildcard_since_literal = true;
                last_was_wildcard = true;
            }
            RustPathPart::Literal(literal) => {
                last_was_wildcard = false;
                if literal.is_empty() {
                    continue;
                }
                if expected[pos..].starts_with(literal.as_str()) {
                    pos += literal.len();
                } else if wildcard_since_literal {
                    // A gap is only justified by a preceding opaque operand.
                    let Some(at) = expected[pos..].find(literal.as_str()) else {
                        return false;
                    };
                    pos += at + literal.len();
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
