use super::*;

pub(super) fn occurrence_in_string(spans: &[StringSpan], idx: usize, end: usize) -> bool {
    spans
        .iter()
        .any(|span| idx < span.content_end && end > span.content_start)
}

/// `\b<ident>\b`-style match over Unicode identifier characters outside string
/// literals.
pub(super) fn contains_identifier_outside_strings(
    text: &str,
    ident: &str,
    spans: &[StringSpan],
    language: AnchorLanguage,
) -> bool {
    if ident.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(rel) = text[start..].find(ident) {
        let idx = start + rel;
        let end = idx + ident.len();
        if !occurrence_in_string(spans, idx, end)
            && left_ident_boundary_in(text, idx, language)
            && right_ident_boundary_in(text, end, language)
        {
            return true;
        }
        start = next_char_boundary(text, idx);
        if start >= text.len() {
            break;
        }
    }
    false
}

/// Explicit quoted key string: `"<name>"` or `'<name>'` in key position
/// (closing quote followed by optional whitespace then `:`).
pub(super) fn contains_quoted_key(text: &str, name: &str, spans: &[StringSpan]) -> bool {
    if name.is_empty() {
        return false;
    }
    let bytes = text.as_bytes();
    spans.iter().any(|span| {
        if bytes.get(span.content_end).copied() != Some(span.quote) {
            return false;
        }
        if &text[span.content_start..span.content_end] != name {
            return false;
        }
        let mut i = span.content_end + 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        bytes.get(i) == Some(&b':')
    })
}

/// Byte ranges of preserved `#[serde(...)]` / `#![serde(...)]` attributes.
pub(super) fn serde_attribute_regions(text: &str) -> Vec<(usize, usize)> {
    let mut regions = Vec::new();
    let mut search = 0;
    while search < text.len() {
        let next = [
            text[search..].find("#[serde(").map(|r| search + r),
            text[search..].find("#![serde(").map(|r| search + r),
        ]
        .into_iter()
        .flatten()
        .min();
        let Some(start) = next else {
            break;
        };
        let open = start + text[start..].find('(').expect("serde prefix has '('");
        if let Some(close) = matching_paren(text, open, AnchorLanguage::Rust) {
            let mut end = close + 1;
            if text.as_bytes().get(end) == Some(&b']') {
                end += 1;
            }
            regions.push((start, end));
            search = end;
        } else {
            search = open + 1;
        }
    }
    regions
}

/// Wire name of a property declared in a preserved `serde` attribute:
/// `rename = "<name>"`, `tag = "<name>"` or `content = "<name>"` within
/// `#[serde(...)]` / `#![serde(...)]`.
pub(super) fn contains_serde_wire_name(text: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    serde_attribute_regions(text)
        .into_iter()
        .any(|(start, end)| serde_region_has_wire_name(&text[start..end], name))
}

pub(super) fn serde_region_has_wire_name(region: &str, name: &str) -> bool {
    let bytes = region.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        // Skip string literals wholesale so text inside `alias = "rename = ..."`
        // can never be tokenized as a wire-name key.
        if byte == b'"' || byte == b'\'' {
            let Some(close) = closing_quote_index(region, i, AnchorLanguage::Rust) else {
                i += 1;
                continue;
            };
            i = close + 1;
            continue;
        }
        if is_ident_byte(byte) {
            let start = i;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            if matches!(&region[start..i], "rename" | "tag" | "content") {
                let mut j = i;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'=') {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if let Some(close) = closing_quote_index(region, j, AnchorLanguage::Rust)
                        && &region[j + 1..close] == name
                    {
                        return true;
                    }
                }
            }
            continue;
        }
        i += 1;
    }
    false
}

/// Go struct-tag wire name: `json:"<name>"` or `json:"<name>,omitempty"`
/// inside a raw-string struct tag (the Go analogue of a serde rename).
///
/// The tag value is a string *value*, not a quoted key, so the generic
/// quoted-key rule never accepts it; this rule mirrors the Go adapter's
/// `parse_json_tag` (name is the part before the first comma). Only tags in
/// struct-field position count: a raw string that is the operand of an
/// assignment, call argument, or statement (`var s = ...`, `return ...`) is
/// not a field tag, so it never anchors a property name.
pub(super) fn contains_go_json_tag_wire_name(text: &str, name: &str, spans: &[StringSpan]) -> bool {
    if name.is_empty() {
        return false;
    }
    spans.iter().any(|span| {
        if span.quote != b'`' {
            return false;
        }
        if !go_struct_tag_position(text, span.content_start.saturating_sub(1)) {
            return false;
        }
        let tag = &text[span.content_start..span.content_end];
        let mut search = 0usize;
        while let Some(rel) = tag[search..].find("json:\"") {
            let start = search + rel + "json:\"".len();
            let rest = &tag[start..];
            let bytes = rest.as_bytes();
            let mut end = 0usize;
            while end < bytes.len() {
                if bytes[end] == b'\\' {
                    end += 2;
                    continue;
                }
                if bytes[end] == b'"' {
                    break;
                }
                end += 1;
            }
            let value = &rest[..end.min(rest.len())];
            if value.split(',').next().unwrap_or("") == name {
                return true;
            }
            search = start + end.min(rest.len());
            if search >= tag.len() {
                break;
            }
        }
        false
    })
}

/// Whether the raw string opening at `open` sits in struct-tag position: the
/// trailing token of its line, with a declaration-shaped prefix (no
/// assignment, argument, or statement keyword before it).
pub(super) fn go_struct_tag_position(text: &str, open: usize) -> bool {
    let line_start = text[..open].rfind('\n').map_or(0, |at| at + 1);
    let prefix = text[line_start..open].trim();
    let trimmed = prefix.as_bytes();
    if trimmed.is_empty() {
        return false;
    }
    if matches!(
        trimmed[trimmed.len() - 1],
        b'=' | b'(' | b',' | b'+' | b'[' | b'{' | b':'
    ) || prefix.ends_with(":=")
    {
        return false;
    }
    ![
        "var", "const", "return", "func", "if", "for", "switch", "case",
    ]
    .iter()
    .any(|keyword| {
        prefix == *keyword
            || prefix
                .strip_prefix(keyword)
                .is_some_and(|rest| rest.starts_with(char::is_whitespace))
    })
}

/// Pydantic field alias wire name: `alias="<name>"` (or `alias = '<name>'`)
/// as a keyword argument of a `Field`/`Query`/`Path`/`Header`/`Cookie`/
/// `Body`/`Form`/`File` call (the Python analogue of a serde rename).
///
/// The value accepts the same static literal forms the adapter's
/// `element_static_value` accepts: single/double-quoted literals, implicit
/// adjacent-literal concatenation, raw prefixes (`r"..."`), and
/// triple-quoted literals. F-strings and non-literal expressions never
/// anchor.
pub(super) fn contains_python_alias_wire_name(
    text: &str,
    name: &str,
    spans: &[StringSpan],
) -> bool {
    if name.is_empty() {
        return false;
    }
    let bytes = text.as_bytes();
    let mut search = 0usize;
    while let Some(rel) = text[search..].find("alias") {
        let idx = search + rel;
        let end = idx + "alias".len();
        search = end;
        // The keyword occurrence must be an identifier outside strings.
        if !left_ident_boundary_in(text, idx, AnchorLanguage::Python)
            || !right_ident_boundary_in(text, end, AnchorLanguage::Python)
            || occurrence_in_string(spans, idx, end)
        {
            continue;
        }
        // Skip whitespace and expect `=` (not `==`).
        let mut j = end;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if bytes.get(j) != Some(&b'=') || bytes.get(j + 1) == Some(&b'=') {
            continue;
        }
        j += 1;
        // Evaluate a whitespace-separated sequence of static string
        // literals (implicit concatenation) and compare the joined value.
        let mut joined = String::new();
        let mut saw_literal = false;
        let mut fstring = false;
        while j < bytes.len() {
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let Some(start) = python_string_start_at(text, j) else {
                break;
            };
            if start.is_f {
                fstring = true;
                break;
            }
            let (content_start, content_end, after) = scan_python_string_literal(text, start);
            joined.push_str(&text[content_start..content_end]);
            saw_literal = true;
            j = after;
        }
        if !fstring
            && saw_literal
            && joined == name
            // ... and the enclosing call must be a Pydantic field call.
            && enclosing_callee(&text[..idx], spans).is_some_and(|callee| {
                matches!(
                    callee.rsplit('.').next().unwrap_or(callee),
                    "Field" | "Query" | "Path" | "Header" | "Cookie" | "Body" | "Form" | "File"
                )
            })
        {
            return true;
        }
    }
    false
}

/// Bounded token presence outside string literals: if the token starts (ends)
/// with an identifier char, the adjacent character must not be a Unicode
/// identifier char. Markers/symbols that begin or end with punctuation are
/// matched on their literal bytes. Occurrences inside string literals are
/// ignored.
pub(super) fn contains_bounded_token(text: &str, token: &str, language: AnchorLanguage) -> bool {
    if token.is_empty() {
        return false;
    }
    let spans = find_string_spans(text, language);
    let token_bytes = token.as_bytes();
    let check_left = token
        .chars()
        .next()
        .is_some_and(|ch| is_ident_char_in(ch, language));
    let check_right = token
        .chars()
        .next_back()
        .is_some_and(|ch| is_ident_char_in(ch, language));
    let mut start = 0;
    while let Some(rel) = text[start..].find(token) {
        let idx = start + rel;
        let end = idx + token_bytes.len();
        let left_ok = !check_left || left_ident_boundary_in(text, idx, language);
        let right_ok = !check_right || right_ident_boundary_in(text, end, language);
        if left_ok && right_ok && !occurrence_in_string(&spans, idx, end) {
            return true;
        }
        start = next_char_boundary(text, idx);
        if start >= text.len() {
            break;
        }
    }
    false
}

/// True when `text[end..]` continues a method token with call/turbofish syntax:
/// optional whitespace then `(` or `::<`.
pub(super) fn has_method_call_syntax(text: &str, end: usize) -> bool {
    let bytes = text.as_bytes();
    let mut i = end;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    bytes.get(i) == Some(&b'(') || text[i..].starts_with("::<")
}

/// Explicit numeric literal match outside string literals, with identifier
/// boundaries and optional Rust integer suffix (e.g. `200u16`).
pub(super) fn contains_number_literal(text: &str, number: u16, language: AnchorLanguage) -> bool {
    let spans = find_string_spans(text, language);
    let needle = number.to_string();
    let needle_bytes = needle.as_bytes();
    let suffixes = ["u8", "u16", "u32", "u64", "usize", "i32", "i64"];
    let mut start = 0;
    while let Some(rel) = text[start..].find(&needle) {
        let idx = start + rel;
        let end = idx + needle_bytes.len();
        let left_ok = left_ident_boundary_in(text, idx, language);
        let right_ok = if right_ident_boundary_in(text, end, language) {
            true
        } else {
            let rest = &text[end..];
            suffixes.iter().any(|suffix| {
                rest.starts_with(suffix)
                    && right_ident_boundary_in(text, end + suffix.len(), language)
            })
        };
        if left_ok && right_ok && !occurrence_in_string(&spans, idx, end) {
            return true;
        }
        start = next_char_boundary(text, idx);
        if start >= text.len() {
            break;
        }
    }
    false
}
