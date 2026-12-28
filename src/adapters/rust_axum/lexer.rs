//! Line mapping, function-definition indexing, and lexical scanning helpers.

use super::*;

// ---------------------------------------------------------------------------
// Line mapping and citations
// ---------------------------------------------------------------------------

pub(super) struct LineMap {
    line_starts: Vec<usize>,
    pub(super) lines: Vec<String>,
}

impl LineMap {
    pub(super) fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut line_starts = Vec::new();
        let mut lines = Vec::new();
        let mut start = 0usize;
        for (idx, byte) in bytes.iter().enumerate() {
            if *byte == b'\n' {
                line_starts.push(start);
                let mut end = idx;
                if end > start && bytes[end - 1] == b'\r' {
                    end -= 1;
                }
                lines.push(source[start..end].to_owned());
                start = idx + 1;
            }
        }
        if start < source.len() {
            line_starts.push(start);
            let mut end = source.len();
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            lines.push(source[start..end].to_owned());
        }
        Self { line_starts, lines }
    }

    pub(super) fn line_index(&self, offset: usize) -> usize {
        if self.line_starts.is_empty() {
            return 0;
        }
        let index = self.line_starts.partition_point(|start| *start <= offset);
        index
            .saturating_sub(1)
            .min(self.lines.len().saturating_sub(1))
    }

    pub(super) fn citation(&self, file: &str, start_line: usize, end_line: usize) -> Citation {
        if self.lines.is_empty() {
            return Citation {
                file: file.to_owned(),
                start_line: 1,
                end_line: 1,
                snippet: String::new(),
            };
        }
        let last = self.lines.len() - 1;
        let start = start_line.min(last);
        let max_end = start + MAX_SPAN_LINE_DIFF as usize;
        let end = end_line.min(max_end).min(last).max(start);
        Citation {
            file: file.to_owned(),
            start_line: (start + 1) as u32,
            end_line: (end + 1) as u32,
            snippet: self.lines[start..=end].join("\n"),
        }
    }
}

// ---------------------------------------------------------------------------
// Function-definition index
// ---------------------------------------------------------------------------

pub(super) struct FnDef {
    pub(super) name: String,
    pub(super) def_start: usize,
    pub(super) sig_end: usize,
    pub(super) def_end: usize,
    pub(super) citation: Citation,
}

pub(super) struct FileData {
    pub(super) rel: String,
    pub(super) source: String,
    pub(super) lines: LineMap,
    pub(super) fns: Vec<FnDef>,
}

#[derive(Clone, Copy)]
pub(super) struct FnKey {
    pub(super) file_idx: usize,
    pub(super) fn_idx: usize,
}

pub(super) fn build_fn_index(files: &[FileData]) -> HashMap<String, Vec<FnKey>> {
    let mut index: HashMap<String, Vec<FnKey>> = HashMap::new();
    for (file_idx, file) in files.iter().enumerate() {
        for (fn_idx, def) in file.fns.iter().enumerate() {
            index
                .entry(def.name.clone())
                .or_default()
                .push(FnKey { file_idx, fn_idx });
        }
    }
    index
}

pub(super) fn scan_fns(source: &str, lines: &LineMap, rel: &str) -> Vec<FnDef> {
    let bytes = source.as_bytes();
    let mut defs = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            if &source[i..end] == "fn" {
                let name_start = skip_trivia_until(source, end, bytes.len());
                if name_start < bytes.len() && is_ident_start(bytes[name_start]) {
                    let name_end = scan_ident_end(source, name_start);
                    let name = source[name_start..name_end].to_owned();
                    let mut k = name_end;
                    let mut paren_depth = 0usize;
                    let mut bracket_depth = 0usize;
                    let mut open_brace = None;
                    while k < bytes.len() {
                        if let Some(next) = skip_noncode_at(source, k) {
                            k = next;
                            continue;
                        }
                        if k >= bytes.len() {
                            break;
                        }
                        match bytes[k] {
                            b'{' if paren_depth == 0 && bracket_depth == 0 => {
                                open_brace = Some(k);
                                break;
                            }
                            b';' if paren_depth == 0 && bracket_depth == 0 => break,
                            b'(' => paren_depth += 1,
                            b')' => paren_depth = paren_depth.saturating_sub(1),
                            b'[' => bracket_depth += 1,
                            b']' => bracket_depth = bracket_depth.saturating_sub(1),
                            _ => {}
                        }
                        k = advance_char(source, k);
                    }
                    if let Some(open) = open_brace
                        && let Some(close) = find_matching_delim(source, open, b'{', b'}')
                    {
                        let start_line = lines.line_index(i);
                        let end_line = lines.line_index(open);
                        let citation = lines.citation(rel, start_line, end_line);
                        defs.push(FnDef {
                            name,
                            def_start: i,
                            sig_end: open,
                            def_end: close + 1,
                            citation,
                        });
                        i = close + 1;
                        continue;
                    }
                    i = name_end;
                    continue;
                }
            }
            i = end;
            continue;
        }
        i = advance_char(source, i);
    }
    defs
}

// ---------------------------------------------------------------------------
// Lexical helpers: comments, strings, raw strings, char literals
// ---------------------------------------------------------------------------

pub(super) fn advance_char(source: &str, index: usize) -> usize {
    index + source[index..].chars().next().map_or(1, char::len_utf8)
}

pub(super) fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

pub(super) fn scan_ident_end(source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    let mut end = start;
    while end < bytes.len() && is_ident_continue(bytes[end]) {
        end += 1;
    }
    end
}

/// Scan a Rust identifier, unwrapping raw identifiers (`r#type` -> `type`).
/// Returns the end offset and the logical name.
pub(super) fn scan_logical_ident(source: &str, start: usize) -> (usize, String) {
    let bytes = source.as_bytes();
    let end = scan_ident_end(source, start);
    if &source[start..end] == "r" && bytes.get(end) == Some(&b'#') {
        let raw_start = end + 1;
        if raw_start < bytes.len() && is_ident_start(bytes[raw_start]) {
            let raw_end = scan_ident_end(source, raw_start);
            return (raw_end, source[raw_start..raw_end].to_owned());
        }
    }
    (end, source[start..end].to_owned())
}

pub(super) fn skip_noncode_at(source: &str, index: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if index >= bytes.len() {
        return None;
    }
    if bytes[index] == b'/' {
        if bytes.get(index + 1) == Some(&b'/') {
            return Some(skip_line_comment(source, index));
        }
        if bytes.get(index + 1) == Some(&b'*') {
            return Some(skip_block_comment(source, index));
        }
    }
    if let Some((_, _, after)) = raw_string_bounds(source, index, bytes.len()) {
        return Some(after);
    }
    if bytes[index] == b'"' {
        return Some(skip_normal_string(source, index));
    }
    if (bytes[index] == b'b' || bytes[index] == b'c') && bytes.get(index + 1) == Some(&b'"') {
        return Some(skip_normal_string(source, index + 1));
    }
    if bytes[index] == b'\'' {
        return rust_char_literal_end(source, index);
    }
    None
}

pub(super) fn skip_line_comment(source: &str, index: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = index + 2;
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

pub(super) fn skip_block_comment(source: &str, index: usize) -> usize {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut i = index;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth = depth.saturating_sub(1);
            i += 2;
            if depth == 0 {
                return i;
            }
            continue;
        }
        i = advance_char(source, i);
    }
    bytes.len()
}

fn skip_normal_string(source: &str, quote_index: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = quote_index + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i < bytes.len() {
                i = advance_char(source, i);
            }
            continue;
        }
        if bytes[i] == b'"' {
            return i + 1;
        }
        i = advance_char(source, i);
    }
    bytes.len()
}

fn raw_string_bounds(source: &str, pos: usize, limit: usize) -> Option<(usize, usize, usize)> {
    let bytes = source.as_bytes();
    if pos >= limit {
        return None;
    }
    let r_pos = match bytes[pos] {
        b'r' => pos,
        b'b' | b'c' if bytes.get(pos + 1) == Some(&b'r') => pos + 1,
        _ => return None,
    };
    if r_pos >= limit {
        return None;
    }
    let mut q = r_pos + 1;
    let mut hashes = 0usize;
    while q < limit && bytes[q] == b'#' {
        hashes += 1;
        q += 1;
    }
    if q >= limit || bytes[q] != b'"' {
        return None;
    }
    let content_start = q + 1;
    let mut j = content_start;
    while j < limit {
        if bytes[j] == b'"' {
            let mut k = j + 1;
            let mut matched = 0usize;
            while matched < hashes && k < limit && bytes.get(k) == Some(&b'#') {
                matched += 1;
                k += 1;
            }
            if matched == hashes {
                return Some((content_start, j, k));
            }
        }
        j = advance_char(source, j);
    }
    None
}

fn rust_char_literal_end(source: &str, quote_index: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = quote_index + 1;
    let first = *bytes.get(i)?;
    if first == b'\'' || first == b'\n' {
        return None;
    }
    if first == b'\\' {
        i += 1;
        let escape = *bytes.get(i)?;
        match escape {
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
                    let byte = *bytes.get(i)?;
                    if !byte.is_ascii_hexdigit() {
                        return None;
                    }
                    i += 1;
                }
            }
            _ => {
                i = advance_char(source, i);
            }
        }
    } else {
        i = advance_char(source, i);
    }
    if bytes.get(i) == Some(&b'\'') {
        Some(i + 1)
    } else {
        None
    }
}

pub(super) fn skip_trivia_until(source: &str, mut index: usize, end: usize) -> usize {
    let bytes = source.as_bytes();
    while index < end {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if byte == b'/' && index + 1 < end {
            if bytes[index + 1] == b'/' {
                index = skip_line_comment(source, index).min(end);
                continue;
            }
            if bytes[index + 1] == b'*' {
                index = skip_block_comment(source, index).min(end);
                continue;
            }
        }
        break;
    }
    index
}

pub(super) fn find_matching_delim(
    source: &str,
    open: usize,
    open_byte: u8,
    close_byte: u8,
) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(open) != Some(&open_byte) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == open_byte {
            depth += 1;
        } else if bytes[i] == close_byte {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
        i = advance_char(source, i);
    }
    None
}

pub(super) fn parse_string_literal_at(
    source: &str,
    pos: usize,
    limit: usize,
) -> Option<(String, usize)> {
    let bytes = source.as_bytes();
    if pos >= limit {
        return None;
    }
    if let Some((content_start, content_end, after)) = raw_string_bounds(source, pos, limit) {
        return Some((source[content_start..content_end].to_owned(), after));
    }
    let quote_index = if bytes[pos] == b'"' {
        pos
    } else if (bytes[pos] == b'b' || bytes[pos] == b'c') && bytes.get(pos + 1) == Some(&b'"') {
        pos + 1
    } else {
        return None;
    };
    let mut out = String::new();
    let mut i = quote_index + 1;
    while i < limit {
        match bytes[i] {
            b'\\' => {
                i += 1;
                if i >= limit {
                    return None;
                }
                match bytes[i] {
                    b'"' => {
                        out.push('"');
                        i += 1;
                    }
                    b'\\' => {
                        out.push('\\');
                        i += 1;
                    }
                    b'n' => {
                        out.push('\n');
                        i += 1;
                    }
                    b'r' => {
                        out.push('\r');
                        i += 1;
                    }
                    b't' => {
                        out.push('\t');
                        i += 1;
                    }
                    b'0' => {
                        out.push('\0');
                        i += 1;
                    }
                    b'\n' => {
                        i += 1;
                        while i < limit && (bytes[i] == b' ' || bytes[i] == b'\t') {
                            i += 1;
                        }
                    }
                    b'u' => {
                        if bytes.get(i + 1) != Some(&b'{') {
                            return None;
                        }
                        i += 2;
                        let mut value = 0u32;
                        let mut digits = 0usize;
                        while i < limit && bytes[i] != b'}' {
                            let digit = hex_digit(bytes[i])?;
                            value = value.checked_mul(16)?.checked_add(u32::from(digit))?;
                            digits += 1;
                            i += 1;
                        }
                        if i >= limit || digits == 0 {
                            return None;
                        }
                        out.push(char::from_u32(value)?);
                        i += 1;
                    }
                    b'x' => {
                        let high = *bytes.get(i + 1)?;
                        let low = *bytes.get(i + 2)?;
                        if i + 2 >= limit {
                            return None;
                        }
                        let value = hex_digit(high)? * 16 + hex_digit(low)?;
                        out.push(char::from_u32(u32::from(value))?);
                        i += 3;
                    }
                    _ => {
                        let next = advance_char(source, i);
                        out.push_str(&source[i..next]);
                        i = next;
                    }
                }
            }
            b'"' => return Some((out, i + 1)),
            _ => {
                let next = advance_char(source, i);
                out.push_str(&source[i..next]);
                i = next;
            }
        }
    }
    None
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(super) fn starts_with_keyword(source: &str, start: usize, end: usize, keyword: &str) -> bool {
    let keyword_end = start + keyword.len();
    if keyword_end > end {
        return false;
    }
    source.get(start..keyword_end) == Some(keyword)
        && (keyword_end == end
            || !source
                .as_bytes()
                .get(keyword_end)
                .is_some_and(|byte| is_ident_continue(*byte)))
}

pub(super) fn contains_code_identifier(source: &str, target: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            if &source[i..end] == target {
                return true;
            }
            i = end;
            continue;
        }
        i = advance_char(source, i);
    }
    false
}

pub(super) fn contains_code_substring(source: &str, needle: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if source[i..].starts_with(needle) {
            return true;
        }
        i = advance_char(source, i);
    }
    false
}

pub(super) fn contains_code_path(source: &str, segments: &[&str]) -> bool {
    let Some(first_segment) = segments.first() else {
        return false;
    };
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut matched = 0usize;
    let mut need_sep = false;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if need_sep {
            if bytes[i] == b':' && bytes.get(i + 1) == Some(&b':') {
                i += 2;
                need_sep = false;
                continue;
            }
            matched = 0;
            need_sep = false;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            let ident = &source[i..end];
            if ident == segments[matched] {
                matched += 1;
            } else if ident == *first_segment {
                matched = 1;
            } else {
                matched = 0;
            }
            if matched == segments.len() {
                return true;
            }
            if matched > 0 {
                need_sep = true;
            }
            i = end;
            continue;
        }
        matched = 0;
        need_sep = false;
        i = advance_char(source, i);
    }
    false
}

pub(super) fn contains_outside_comments(source: &str, needle: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' {
            if bytes.get(i + 1) == Some(&b'/') {
                i = skip_line_comment(source, i);
                continue;
            }
            if bytes.get(i + 1) == Some(&b'*') {
                i = skip_block_comment(source, i);
                continue;
            }
        }
        if source[i..].starts_with(needle) {
            return true;
        }
        i = advance_char(source, i);
    }
    false
}
