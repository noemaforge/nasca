//! Line mapping, lexical masking, and character/token helpers over masked Blood code.

use super::*;

pub(super) fn split_lines_no_cr(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    for (idx, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            let mut end = idx;
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            lines.push(source[start..end].to_owned());
            start = idx + 1;
        }
    }
    if start < source.len() {
        let mut end = source.len();
        if end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        lines.push(source[start..end].to_owned());
    }
    lines
}

pub(super) fn mask_string_interiors(scanned: &str) -> String {
    let spans = lexical::string_spans(Family::Blood, scanned);
    let mut out = scanned.as_bytes().to_vec();
    for span in spans {
        let start = span.content_start.min(out.len());
        let end = span.content_end.min(out.len());
        for byte in &mut out[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    // Safety: we only replaced bytes inside string spans with ASCII spaces.
    String::from_utf8(out).expect("masked Blood source remains valid UTF-8")
}

pub(super) struct ParsedFile {
    pub(super) rel: String,
    pub(super) namespace: Option<String>,
    pub(super) raw_lines: Vec<String>,
    pub(super) scanned: String,
    pub(super) code: String,
    pub(super) string_spans: Vec<lexical::Span>,
    pub(super) line_starts: Vec<usize>,
}

impl ParsedFile {
    pub(super) fn parse(rel: String, source: &str) -> Self {
        let raw_lines = split_lines_no_cr(source);
        let line_refs: Vec<&str> = raw_lines.iter().map(String::as_str).collect();
        let scanned_lines = lexical::scan_text(Family::Blood, &line_refs);
        let scanned = scanned_lines.join("\n");
        let string_spans = lexical::string_spans(Family::Blood, &scanned);

        let mut code_bytes = scanned.as_bytes().to_vec();
        for span in &string_spans {
            let start = span.content_start.min(code_bytes.len());
            let end = span.content_end.min(code_bytes.len());
            for byte in &mut code_bytes[start..end] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
        }
        let code = String::from_utf8(code_bytes).expect("masked Blood source remains valid UTF-8");

        let mut line_starts = Vec::with_capacity(scanned_lines.len());
        let mut offset = 0usize;
        for (idx, line) in scanned_lines.iter().enumerate() {
            line_starts.push(offset);
            offset += line.len();
            if idx + 1 < scanned_lines.len() {
                offset += 1; // '\n'
            }
        }

        let namespace = parse_namespace(&code);
        Self {
            rel,
            namespace,
            raw_lines,
            scanned,
            code,
            string_spans,
            line_starts,
        }
    }

    pub(super) fn line_index(&self, offset: usize) -> usize {
        if self.line_starts.is_empty() {
            return 0;
        }
        let idx = self.line_starts.partition_point(|start| *start <= offset);
        idx.saturating_sub(1)
            .min(self.raw_lines.len().saturating_sub(1))
    }

    pub(super) fn citation(&self, start_line: usize, end_line: usize) -> Citation {
        if self.raw_lines.is_empty() {
            return Citation {
                file: self.rel.clone(),
                start_line: 1,
                end_line: 1,
                snippet: String::new(),
            };
        }
        let last = self.raw_lines.len() - 1;
        let start = start_line.min(last);
        let max_end = start + MAX_SPAN_LINE_DIFF as usize;
        let end = end_line.min(max_end).min(last).max(start);
        Citation {
            file: self.rel.clone(),
            start_line: (start + 1) as u32,
            end_line: (end + 1) as u32,
            snippet: self.raw_lines[start..=end].join("\n"),
        }
    }

    pub(super) fn snippet(&self, start_line: usize, end_line: usize) -> String {
        if self.raw_lines.is_empty() {
            return String::new();
        }
        let last = self.raw_lines.len() - 1;
        let start = start_line.min(last);
        let end = end_line.min(last).max(start);
        self.raw_lines[start..=end].join("\n")
    }

    /// Read a string literal whose opening quote (or `r` prefix) starts at `pos`.
    pub(super) fn string_literal_at(&self, pos: usize) -> Option<(String, usize)> {
        let bytes = self.code.as_bytes();
        let (quote_pos, is_raw) = if bytes.get(pos) == Some(&b'"') {
            (pos, false)
        } else if bytes.get(pos) == Some(&b'r') && bytes.get(pos + 1) == Some(&b'"') {
            (pos + 1, true)
        } else {
            return None;
        };
        let span = self
            .string_spans
            .iter()
            .find(|span| span.quote == b'"' && span.content_start == quote_pos + 1)?;
        let raw_content = &self.scanned[span.content_start..span.content_end];
        let decoded = if is_raw {
            raw_content.to_owned()
        } else {
            decode_blood_string(raw_content)
        };
        let end = (span.content_end + 1).min(self.scanned.len());
        Some((decoded, end))
    }
}

pub(super) fn decode_blood_string(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut chars = content.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('0') => out.push('\0'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(super) fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

pub(super) fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

pub(super) fn skip_ws(text: &str, mut idx: usize) -> usize {
    let bytes = text.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

pub(super) fn skip_ws_back(text: &str, mut idx: usize) -> usize {
    let bytes = text.as_bytes();
    while idx > 0 && bytes[idx - 1].is_ascii_whitespace() {
        idx -= 1;
    }
    idx
}

pub(super) fn read_ident(text: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if start >= bytes.len() || !is_ident_start(bytes[start]) {
        return None;
    }
    let mut end = start + 1;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    Some((&text[start..end], end))
}

pub(super) fn read_dotted_path(text: &str, start: usize) -> Option<(String, usize)> {
    let (first, mut end) = read_ident(text, start)?;
    let mut path = first.to_owned();
    loop {
        let after_ws = skip_ws(text, end);
        if text.as_bytes().get(after_ws) != Some(&b'.') {
            break;
        }
        let next = skip_ws(text, after_ws + 1);
        let Some((seg, seg_end)) = read_ident(text, next) else {
            break;
        };
        path.push('.');
        path.push_str(seg);
        end = seg_end;
    }
    Some((path, end))
}

pub(super) fn is_word_boundary_before(text: &str, pos: usize) -> bool {
    pos == 0 || !is_ident_byte(text.as_bytes()[pos - 1])
}

pub(super) fn is_word_boundary_after(text: &str, end: usize) -> bool {
    end >= text.len() || !is_ident_byte(text.as_bytes()[end])
}

pub(super) fn contains_ident(code: &str, needle: &str) -> bool {
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find(needle) {
        let start = offset + rel;
        let end = start + needle.len();
        if is_word_boundary_before(code, start) && is_word_boundary_after(code, end) {
            return true;
        }
        offset = start + 1;
    }
    false
}

pub(super) fn contains_dot_prefix(code: &str, prefix: &str) -> bool {
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find(prefix) {
        let start = offset + rel;
        let end = start + prefix.len();
        if is_word_boundary_before(code, start) && code.as_bytes().get(end) == Some(&b'.') {
            return true;
        }
        offset = start + 1;
    }
    false
}

pub(super) fn find_matching(text: &str, open_pos: usize, open: u8, close: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_pos) != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    for (idx, byte) in bytes.iter().enumerate().skip(open_pos) {
        if *byte == open {
            depth += 1;
        } else if *byte == close {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

pub(super) fn split_top_level(text: &str, sep: u8) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;
    for (idx, byte) in bytes.iter().enumerate() {
        match *byte {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b'<' => angle += 1,
            b'>' => {
                // Skip `=>` arrow.
                if idx == 0 || bytes[idx - 1] != b'=' {
                    angle = angle.saturating_sub(1);
                }
            }
            b if b == sep && paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                parts.push(&text[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start <= text.len() {
        parts.push(&text[start..]);
    }
    parts
}

pub(super) fn split_top_level_offsets(text: &str, base: usize, sep: u8) -> Vec<(usize, usize)> {
    let mut parts = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;
    for (idx, byte) in bytes.iter().enumerate() {
        match *byte {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b'<' => angle += 1,
            b'>' => {
                if idx == 0 || bytes[idx - 1] != b'=' {
                    angle = angle.saturating_sub(1);
                }
            }
            b if b == sep && paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                parts.push((base + start, base + idx));
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start <= text.len() {
        parts.push((base + start, base + text.len()));
    }
    parts
}

pub(super) fn parse_namespace(code: &str) -> Option<String> {
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find("namespace") {
        let start = offset + rel;
        let end = start + "namespace".len();
        if is_word_boundary_before(code, start) && is_word_boundary_after(code, end) {
            let line_start = code[..start].rfind('\n').map_or(0, |p| p + 1);
            if code[line_start..start].trim().is_empty() {
                let path_start = skip_ws(code, end);
                if let Some((ns, _)) = read_dotted_path(code, path_start) {
                    return Some(ns);
                }
            }
        }
        offset = start + 1;
    }
    None
}

pub(super) fn has_derive_containing(code: &str, target: &[&str]) -> bool {
    let needle = "@derive";
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find(needle) {
        let start = offset + rel;
        let end = start + needle.len();
        if is_word_boundary_after(code, end) {
            let after = skip_ws(code, end);
            if code.as_bytes().get(after) == Some(&b'(')
                && let Some(close) = find_matching(code, after, b'(', b')')
            {
                let inner = &code[after + 1..close];
                let expected = target.join(".");
                if split_top_level(inner, b',')
                    .iter()
                    .any(|item| item.trim() == expected)
                {
                    return true;
                }
                offset = close + 1;
                continue;
            }
        }
        offset = start + 1;
    }
    false
}

/// Skip optional `pub` / `priv` visibility prefix.
pub(super) fn skip_visibility(code: &str, mut pos: usize) -> usize {
    loop {
        pos = skip_ws(code, pos);
        if let Some((word, end)) = read_ident(code, pos)
            && matches!(word, "pub" | "priv" | "mut")
        {
            pos = end;
            continue;
        }
        return pos;
    }
}

/// Skip an optional `@name(...)` or `@name` attribute starting at `@`.
pub(super) fn skip_attribute(code: &str, at: usize) -> Option<usize> {
    if code.as_bytes().get(at) != Some(&b'@') {
        return None;
    }
    let (_, after_path) = read_dotted_path(code, at + 1)?;
    let after_ws = skip_ws(code, after_path);
    if code.as_bytes().get(after_ws) == Some(&b'(') {
        let close = find_matching(code, after_ws, b'(', b')')?;
        Some(close + 1)
    } else {
        Some(after_path)
    }
}
