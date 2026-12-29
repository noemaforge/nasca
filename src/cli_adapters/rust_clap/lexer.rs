//! Rust lexical scanner, `#[cfg(test)]` masking, and syntactic helpers.

use super::*;

// ---------------------------------------------------------------------------
// Rust lexical scanner (comments, strings, raw strings, char vs lifetime)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub(super) struct RustString {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) content_start: usize,
    pub(super) content_end: usize,
    pub(super) is_raw: bool,
}

pub(super) struct RustLexed {
    pub(super) masked: String,
    pub(super) strings: Vec<RustString>,
}

impl RustLexed {
    pub(super) fn string_content_at(&self, source: &str, idx: usize) -> Option<(String, usize)> {
        let idx = skip_ws(source, idx);
        let pos = self.strings.binary_search_by_key(&idx, |s| s.start).ok()?;
        let s = self.strings[pos];
        let raw_content = &source[s.content_start..s.content_end];
        let value = if s.is_raw {
            raw_content.to_owned()
        } else {
            unescape_rust_string(raw_content)
        };
        Some((value, s.end))
    }

    pub(super) fn char_literal_at(&self, source: &str, idx: usize) -> Option<(char, usize)> {
        let idx = skip_ws(source, idx);
        let bytes = source.as_bytes();
        let quote_pos = if bytes.get(idx) == Some(&b'b') && bytes.get(idx + 1) == Some(&b'\'') {
            idx + 1
        } else if bytes.get(idx) == Some(&b'\'') {
            idx
        } else {
            return None;
        };
        let end = scan_char_literal(bytes, quote_pos)?;
        let inner = &source[quote_pos + 1..end - 1];
        let ch = if let Some(rest) = inner.strip_prefix('\\') {
            match rest.chars().next()? {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                '\\' => '\\',
                '\'' => '\'',
                '"' => '"',
                '0' => '\0',
                other => other,
            }
        } else {
            inner.chars().next()?
        };
        Some((ch, end))
    }
}

pub(super) fn blank_range(bytes: &mut [u8], start: usize, end: usize) {
    let len = bytes.len();
    for b in &mut bytes[start.min(len)..end.min(len)] {
        if *b != b'\n' && *b != b'\r' {
            *b = b' ';
        }
    }
}

pub(super) fn lex_rust(source: &str) -> RustLexed {
    let src = source.as_bytes();
    let mut no_comments = src.to_vec();
    let mut masked = src.to_vec();
    let mut strings = Vec::new();
    let mut i = 0usize;
    while i < src.len() {
        // Line comment
        if src[i] == b'/' && src.get(i + 1) == Some(&b'/') {
            let start = i;
            i += 2;
            while i < src.len() && src[i] != b'\n' {
                i += 1;
            }
            blank_range(&mut no_comments, start, i);
            blank_range(&mut masked, start, i);
            continue;
        }
        // Nested block comment
        if src[i] == b'/' && src.get(i + 1) == Some(&b'*') {
            let start = i;
            let mut depth = 1usize;
            i += 2;
            while i < src.len() && depth > 0 {
                if src[i] == b'/' && src.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if src[i] == b'*' && src.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            blank_range(&mut no_comments, start, i);
            blank_range(&mut masked, start, i);
            continue;
        }
        // Raw string: r"...", r#"..."#, br#"..."#, cr#"..."#
        if let Some((end, cs, ce)) = try_scan_raw_string(src, i) {
            let is_prefix = i == 0 || !is_ident_continue(src[i - 1]);
            if is_prefix {
                strings.push(RustString {
                    start: i,
                    end,
                    content_start: cs,
                    content_end: ce,
                    is_raw: true,
                });
                blank_range(&mut masked, i, end);
                i = end;
                continue;
            }
        }
        // Normal string: "...", b"...", c"..."
        if let Some((end, cs, ce)) = try_scan_normal_string(src, i) {
            let is_prefix = src[i] == b'"' || i == 0 || !is_ident_continue(src[i - 1]);
            if is_prefix {
                strings.push(RustString {
                    start: i,
                    end,
                    content_start: cs,
                    content_end: ce,
                    is_raw: false,
                });
                blank_range(&mut masked, i, end);
                i = end;
                continue;
            }
        }
        // Byte char literal b'...'
        if src[i] == b'b'
            && src.get(i + 1) == Some(&b'\'')
            && (i == 0 || !is_ident_continue(src[i - 1]))
            && let Some(end) = scan_char_literal(src, i + 1)
        {
            blank_range(&mut masked, i, end);
            i = end;
            continue;
        }
        // Char literal '...' (never lifetimes 'a)
        if src[i] == b'\''
            && let Some(end) = scan_char_literal(src, i)
        {
            blank_range(&mut masked, i, end);
            i = end;
            continue;
        }
        i += 1;
    }
    RustLexed {
        masked: String::from_utf8(masked).unwrap_or_else(|_| source.to_owned()),
        strings,
    }
}

pub(super) fn try_scan_raw_string(bytes: &[u8], start: usize) -> Option<(usize, usize, usize)> {
    let mut i = start;
    if matches!(bytes.get(i), Some(b'b' | b'c')) && bytes.get(i + 1) == Some(&b'r') {
        i += 2;
    } else if bytes.get(i) == Some(&b'r') {
        i += 1;
    } else {
        return None;
    }
    let mut hashes = 0usize;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    let content_start = i + 1;
    let mut j = content_start;
    while j < bytes.len() {
        if bytes[j] == b'"' {
            let mut h = 0usize;
            while h < hashes && bytes.get(j + 1 + h) == Some(&b'#') {
                h += 1;
            }
            if h == hashes {
                return Some((j + 1 + hashes, content_start, j));
            }
        }
        j += 1;
    }
    Some((bytes.len(), content_start, bytes.len()))
}

pub(super) fn try_scan_normal_string(bytes: &[u8], start: usize) -> Option<(usize, usize, usize)> {
    let quote_pos = if bytes.get(start) == Some(&b'"') {
        start
    } else if matches!(bytes.get(start), Some(b'b' | b'c')) && bytes.get(start + 1) == Some(&b'"') {
        start + 1
    } else {
        return None;
    };
    let content_start = quote_pos + 1;
    let mut i = content_start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i = (i + 2).min(bytes.len()),
            b'"' => return Some((i + 1, content_start, i)),
            _ => i += 1,
        }
    }
    Some((bytes.len(), content_start, bytes.len()))
}

pub(super) fn scan_char_literal(bytes: &[u8], quote_pos: usize) -> Option<usize> {
    if bytes.get(quote_pos) != Some(&b'\'') {
        return None;
    }
    let mut i = quote_pos + 1;
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'\\' {
        i += 1;
        if i >= bytes.len() {
            return None;
        }
        match bytes[i] {
            b'u' if bytes.get(i + 1) == Some(&b'{') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'}' && bytes[i] != b'\n' {
                    i += 1;
                }
                if bytes.get(i) != Some(&b'}') {
                    return None;
                }
                i += 1;
            }
            b'x' => {
                i += 1;
                let mut count = 0usize;
                while count < 2 && i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                    i += 1;
                    count += 1;
                }
            }
            _ => i += 1,
        }
        return (bytes.get(i) == Some(&b'\'')).then_some(i + 1);
    }
    let ch_len = utf8_char_len(bytes[i]);
    let end = i + ch_len;
    if end < bytes.len() && bytes[end] == b'\'' {
        Some(end + 1)
    } else {
        None
    }
}

pub(super) fn utf8_char_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first < 0xE0 {
        2
    } else if first < 0xF0 {
        3
    } else {
        4
    }
}

pub(super) fn unescape_rust_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some('\'') => out.push('\''),
                Some('0') => out.push('\0'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => break,
            }
        } else {
            out.push(ch);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// #[cfg(test)] masking (preserves byte offsets and line numbers)
// ---------------------------------------------------------------------------

pub(super) fn mask_cfg_test_items(source: &str) -> (String, bool) {
    let lexed = lex_rust(source);
    let masked = &lexed.masked;
    let bytes = masked.as_bytes();
    let mut out = source.as_bytes().to_vec();
    let mut skipped = false;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'#'
            && let Some((is_inner, attr_end)) = parse_attr_bounds(masked, i)
        {
            let inner_start = if is_inner { i + 3 } else { i + 2 };
            let attr_inner = masked[inner_start..attr_end - 1].trim();
            if is_cfg_test_attr(attr_inner) {
                skipped = true;
                if is_inner {
                    let len = out.len();
                    blank_range(&mut out, 0, len);
                    return (
                        String::from_utf8(out).unwrap_or_else(|_| source.to_owned()),
                        true,
                    );
                }
                let item_end = find_attributed_item_end(masked, attr_end);
                blank_range(&mut out, i, item_end);
                i = item_end;
                continue;
            }
            i = attr_end;
            continue;
        }
        i += 1;
    }
    (
        String::from_utf8(out).unwrap_or_else(|_| source.to_owned()),
        skipped,
    )
}

pub(super) fn is_cfg_test_attr(attr_inner: &str) -> bool {
    let Some(rest) = attr_inner.strip_prefix("cfg") else {
        return false;
    };
    let rest = rest.trim_start();
    if !rest.starts_with('(') {
        return false;
    }
    let Some(close) = find_matching_delim(rest, 0, b'(', b')') else {
        return false;
    };
    let expr = rest[1..close].trim();
    if expr == "test" {
        return true;
    }
    if let Some(all_rest) = expr.strip_prefix("all") {
        let all_rest = all_rest.trim_start();
        if let Some(all_close) = find_matching_delim(all_rest, 0, b'(', b')') {
            return split_top_level(&all_rest[1..all_close], b',')
                .iter()
                .any(|part| part.trim() == "test");
        }
    }
    false
}

pub(super) fn find_attributed_item_end(masked: &str, mut idx: usize) -> usize {
    let bytes = masked.as_bytes();
    loop {
        idx = skip_ws(masked, idx);
        if bytes.get(idx) == Some(&b'#')
            && let Some((false, end)) = parse_attr_bounds(masked, idx)
        {
            idx = end;
            continue;
        }
        break;
    }
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    while idx < bytes.len() {
        match bytes[idx] {
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b';' if paren_depth == 0 && bracket_depth == 0 => return idx + 1,
            b'{' if paren_depth == 0 && bracket_depth == 0 => {
                return find_matching_delim(masked, idx, b'{', b'}')
                    .map_or(bytes.len(), |end| end + 1);
            }
            _ => {}
        }
        idx += 1;
    }
    bytes.len()
}

// ---------------------------------------------------------------------------
// Type mapping & small syntactic helpers
// ---------------------------------------------------------------------------

pub(super) fn unwrap_option_vec_box(ty: &str) -> (String, bool, bool) {
    let mut cur = ty.trim();
    let mut is_opt = false;
    let mut is_vec = false;
    loop {
        if let Some(inner) = strip_generic(cur, "Option") {
            is_opt = true;
            cur = inner;
        } else if let Some(inner) = strip_generic(cur, "Vec") {
            is_vec = true;
            cur = inner;
        } else if let Some(inner) = strip_generic(cur, "Box") {
            cur = inner;
        } else if let Some(inner) = strip_generic(cur, "Arc") {
            cur = inner;
        } else {
            break;
        }
    }
    let simple = cur.rsplit("::").next().unwrap_or(cur).trim();
    (simple.to_owned(), is_opt, is_vec)
}

pub(super) fn strip_generic<'a>(ty: &'a str, wrapper: &str) -> Option<&'a str> {
    let trimmed = ty.trim();
    let rest = trimmed
        .strip_prefix(wrapper)
        .or_else(|| trimmed.strip_prefix(&format!("std::option::{wrapper}")))
        .or_else(|| trimmed.strip_prefix(&format!("std::vec::{wrapper}")))
        .or_else(|| trimmed.strip_prefix(&format!("std::boxed::{wrapper}")))?;
    let rest = rest.trim_start();
    if rest.starts_with('<') && rest.ends_with('>') {
        Some(rest[1..rest.len() - 1].trim())
    } else {
        None
    }
}

pub(super) fn rust_type_to_cli_type(
    base_ty: &str,
    is_value_enum: bool,
    value_enums: &BTreeMap<String, DeriveEnum>,
) -> CliValueType {
    if is_value_enum && let Some(en) = value_enums.get(base_ty) {
        let vals: Vec<String> = en
            .variants
            .iter()
            .filter(|v| !v.skip)
            .map(|v| {
                v.value_name
                    .clone()
                    .unwrap_or_else(|| to_kebab_case(&v.ident))
            })
            .collect();
        if !vals.is_empty() {
            return CliValueType::Enum(vals);
        }
    }
    match base_ty {
        "bool" => CliValueType::Bool,
        "PathBuf" | "Path" | "&Path" | "OsString" => CliValueType::Path,
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64" | "i128"
        | "isize" => CliValueType::Int,
        "f32" | "f64" => CliValueType::Float,
        _ => CliValueType::String,
    }
}

pub(super) fn doc_comment_above(lines: &LineMap, start_line: usize) -> Option<String> {
    let mut collected = Vec::new();
    let mut idx = start_line;
    while idx > 0 {
        idx -= 1;
        let line = lines.lines[idx].trim();
        if let Some(rest) = line.strip_prefix("///") {
            let text = rest.strip_prefix(' ').unwrap_or(rest).trim();
            if !text.is_empty() {
                collected.push(text.to_owned());
            } else if !collected.is_empty() {
                break;
            }
        } else if line.is_empty() {
            if !collected.is_empty() {
                break;
            }
        } else if line.starts_with("#[") {
            continue;
        } else {
            break;
        }
    }
    if collected.is_empty() {
        None
    } else {
        collected.reverse();
        Some(collected.join(" "))
    }
}

pub(super) fn extract_string_array(file: &RustFileData, start: usize, end: usize) -> Vec<String> {
    let masked = &file.lexed.masked;
    let s = skip_ws(masked, start);
    let (arr_s, arr_e) = if masked.as_bytes().get(s) == Some(&b'[')
        && let Some(close) = find_matching_delim(masked, s, b'[', b']')
    {
        (s + 1, close)
    } else {
        (start, end)
    };
    let mut out = Vec::new();
    for (es, _) in split_top_level_ranges(masked, arr_s, arr_e, b',') {
        if let Some((val, _)) = file.lexed.string_content_at(&file.source, es) {
            out.push(val);
        }
    }
    out
}

pub(super) fn parse_attr_bounds(masked: &str, hash_pos: usize) -> Option<(bool, usize)> {
    let bytes = masked.as_bytes();
    let (is_inner, bracket_pos) = if bytes.get(hash_pos + 1) == Some(&b'!') {
        (true, hash_pos + 2)
    } else {
        (false, hash_pos + 1)
    };
    if bytes.get(bracket_pos) != Some(&b'[') {
        return None;
    }
    let close = find_matching_delim(masked, bracket_pos, b'[', b']')?;
    Some((is_inner, close + 1))
}

pub(super) fn strip_attr_call<'a>(inner: &'a str, name: &str) -> Option<&'a str> {
    strip_attr_call_range(inner, name)
}

pub(super) fn strip_attr_call_range<'a>(inner: &'a str, name: &str) -> Option<&'a str> {
    let rest = inner.strip_prefix(name)?.trim_start();
    if !rest.starts_with('(') {
        return None;
    }
    let close = find_matching_delim(rest, 0, b'(', b')')?;
    Some(&rest[1..close])
}

pub(super) fn split_attr_entries(
    masked: &str,
    start: usize,
    end: usize,
) -> Vec<(String, Option<(usize, usize)>)> {
    let mut out = Vec::new();
    for (es, ee) in split_top_level_ranges(masked, start, end, b',') {
        let seg = skip_ws(masked, es);
        let Some((key, key_end)) = read_ident(masked, seg) else {
            continue;
        };
        let eq = skip_ws(masked, key_end);
        if eq < ee && masked.as_bytes().get(eq) == Some(&b'=') {
            out.push((key.to_owned(), Some((eq + 1, ee))));
        } else {
            out.push((key.to_owned(), None));
        }
    }
    out
}

pub(super) fn skip_visibility_and_modifiers(masked: &str, mut idx: usize) -> usize {
    let bytes = masked.as_bytes();
    loop {
        idx = skip_ws(masked, idx);
        if let Some((word, end)) = read_ident(masked, idx) {
            match word {
                "pub" => {
                    let next = skip_ws(masked, end);
                    if bytes.get(next) == Some(&b'(')
                        && let Some(close) = find_matching_delim(masked, next, b'(', b')')
                    {
                        idx = close + 1;
                    } else {
                        idx = end;
                    }
                    continue;
                }
                "unsafe" => {
                    idx = end;
                    continue;
                }
                _ => {}
            }
        }
        break;
    }
    idx
}

pub(super) fn find_item_body_brace(masked: &str, mut idx: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut angle = 0usize;
    let mut paren = 0usize;
    while idx < bytes.len() {
        match bytes[idx] {
            b'<' => angle += 1,
            b'>' => angle = angle.saturating_sub(1),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'{' if angle == 0 && paren == 0 => return Some(idx),
            b';' if angle == 0 && paren == 0 => return None,
            _ => {}
        }
        idx += 1;
    }
    None
}

pub(super) fn contains_ident_path(masked: &str, parts: &[&str]) -> bool {
    let joined = parts.join("::");
    let mut search = 0usize;
    while let Some(rel) = masked[search..].find(&joined) {
        let pos = search + rel;
        let end = pos + joined.len();
        let before_ok = pos == 0 || !is_ident_continue(masked.as_bytes()[pos - 1]);
        let after_ok = end >= masked.len() || !is_ident_continue(masked.as_bytes()[end]);
        if before_ok && after_ok {
            return true;
        }
        search = end;
    }
    false
}

pub(super) fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

pub(super) fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub(super) fn skip_ws(text: &str, mut idx: usize) -> usize {
    let bytes = text.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

pub(super) fn read_ident(text: &str, idx: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let start = skip_ws(text, idx);
    if start >= bytes.len() {
        return None;
    }
    let scan_start = if bytes.get(start) == Some(&b'r')
        && bytes.get(start + 1) == Some(&b'#')
        && bytes.get(start + 2).is_some_and(|b| is_ident_start(*b))
    {
        start + 2
    } else if is_ident_start(bytes[start]) {
        start
    } else {
        return None;
    };
    let mut end = scan_start;
    while end < bytes.len() && is_ident_continue(bytes[end]) {
        end += 1;
    }
    Some((&text[start..end], end))
}

pub(super) fn find_matching_delim(
    text: &str,
    open_idx: usize,
    open: u8,
    close: u8,
) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx) != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    for (i, &b) in bytes.iter().enumerate().skip(open_idx) {
        if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

pub(super) fn split_top_level(text: &str, sep: u8) -> Vec<&str> {
    split_top_level_ranges(text, 0, text.len(), sep)
        .into_iter()
        .map(|(s, e)| &text[s..e])
        .collect()
}

pub(super) fn split_top_level_ranges(
    text: &str,
    start: usize,
    end: usize,
    sep: u8,
) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut seg_start = start;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;
    for (i, &b) in bytes
        .iter()
        .enumerate()
        .take(end.min(bytes.len()))
        .skip(start)
    {
        match b {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b'<' if paren == 0 && bracket == 0 && brace == 0 => angle += 1,
            b'>' if paren == 0 && bracket == 0 && brace == 0 => angle = angle.saturating_sub(1),
            _ if b == sep && paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                out.push((seg_start, i));
                seg_start = i + 1;
            }
            _ => {}
        }
    }
    if seg_start < end {
        out.push((seg_start, end));
    }
    out
}
