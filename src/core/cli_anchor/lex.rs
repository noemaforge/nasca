use std::collections::BTreeMap;

use crate::core::lexical::{self, Family};
use crate::io::citation_reader::AnchorLanguage;

use super::helpers::{is_ident_byte, left_boundary, next_char, parse_int_literal, prev_non_ws};
use super::{CodeLiteral, CodeView, RUST_CLI_ATTRIBUTES};

/// Strip comments (and non-CLI attributes/docstrings) while preserving line
/// numbers and byte layout for CLI anchor matching.
#[must_use]
pub fn strip_cli_comments(source: &str, language: AnchorLanguage) -> String {
    match language {
        AnchorLanguage::Rust => strip_rust_cli_comments(source),
        AnchorLanguage::Python => strip_python_cli_comments(source),
        AnchorLanguage::Go | AnchorLanguage::JavaScript => strip_c_like_comments(source, language),
        AnchorLanguage::Other(family) => {
            let lines: Vec<&str> = source.split('\n').collect();
            lexical::scan_text(family, &lines)
                .into_iter()
                .map(|line| line.trim_end_matches('\r').to_owned())
                .collect::<Vec<_>>()
                .join("\n")
        }
    }
}

/// Build a [`CodeView`] from source text by stripping comments first and then
/// separating code structure from string literals.
#[must_use]
pub fn extract_code_and_literals(source: &str, language: AnchorLanguage) -> CodeView {
    let masked = strip_cli_comments(source, language);
    extract_from_masked(&masked, language)
}

/// Extract simple same-file string constant/variable bindings from source text.
#[must_use]
pub fn extract_string_bindings(source: &str, language: AnchorLanguage) -> BTreeMap<String, String> {
    let view = extract_code_and_literals(source, language);
    extract_string_bindings_from_view(&view)
}

/// Extract simple same-file integer constant/variable bindings from source
/// text.
#[must_use]
pub fn extract_int_bindings(source: &str, language: AnchorLanguage) -> BTreeMap<String, i64> {
    let view = extract_code_and_literals(source, language);
    extract_int_bindings_from_view(&view)
}

fn blank_range(out: &mut [u8], start: usize, end: usize) {
    let end = end.min(out.len());
    for byte in &mut out[start..end] {
        if *byte != b'\n' && *byte != b'\r' {
            *byte = b' ';
        }
    }
}

fn strip_rust_cli_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let end = bytes[i..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |rel| i + rel);
            blank_range(&mut out, i, end);
            i = end;
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let end = rust_block_comment_end(bytes, i).unwrap_or(bytes.len());
            blank_range(&mut out, i, end);
            i = end;
            continue;
        }
        if bytes[i] == b'#'
            && let Some((name, end)) = parse_rust_attr(source, i)
        {
            if RUST_CLI_ATTRIBUTES.contains(&name) {
                if let Some(attr_end) = end {
                    // Also blank any comments inside the preserved attribute.
                    let inner = &source[i..attr_end];
                    let mut j = 0;
                    while j < inner.len() {
                        let ib = inner.as_bytes();
                        if ib[j] == b'/' && ib.get(j + 1) == Some(&b'/') {
                            let ce = ib[j..]
                                .iter()
                                .position(|&b| b == b'\n')
                                .map_or(inner.len(), |rel| j + rel);
                            blank_range(&mut out, i + j, i + ce);
                            j = ce;
                            continue;
                        }
                        if ib[j] == b'/' && ib.get(j + 1) == Some(&b'*') {
                            let ce = rust_block_comment_end(ib, j).unwrap_or(inner.len());
                            blank_range(&mut out, i + j, i + ce);
                            j = ce;
                            continue;
                        }
                        if let Some(lit_end) = skip_rust_literal(inner, j) {
                            j = lit_end.max(j + 1);
                            continue;
                        }
                        j = next_char(inner, j);
                    }
                    i = attr_end;
                    continue;
                }
                // Unterminated attribute: fail closed.
                blank_range(&mut out, i, bytes.len());
                break;
            }
            let attr_end = end.unwrap_or_else(|| {
                bytes[i..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(bytes.len(), |rel| i + rel)
            });
            blank_range(&mut out, i, attr_end);
            i = attr_end;
            continue;
        }
        if let Some(lit_end) = skip_rust_literal(source, i) {
            // Blank continuation lines of multiline raw or quoted strings.
            if bytes[i..lit_end].contains(&b'\n') {
                blank_range(&mut out, i, lit_end);
            }
            i = lit_end.max(i + 1);
            continue;
        }
        i = next_char(source, i);
    }
    String::from_utf8(out).unwrap_or_else(|_| source.to_owned())
}

fn rust_block_comment_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return Some(i);
            }
        } else {
            i += 1;
        }
    }
    None
}

fn parse_rust_attr(source: &str, at: usize) -> Option<(&str, Option<usize>)> {
    let bytes = source.as_bytes();
    let inner = bytes.get(at + 1) == Some(&b'!');
    let open = at + 1 + usize::from(inner);
    let body = source[open..].strip_prefix('[')?.trim_start();
    let name_len = body
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(body.len());
    let name = &body[..name_len];
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = bytes[i..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |rel| i + rel);
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = rust_block_comment_end(bytes, i).unwrap_or(bytes.len());
            continue;
        }
        if let Some(lit_end) = skip_rust_literal(source, i) {
            i = lit_end.max(i + 1);
            continue;
        }
        match bytes[i] {
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some((name, Some(i + 1)));
                }
            }
            _ => {}
        }
        i = next_char(source, i);
    }
    Some((name, None))
}

fn skip_rust_literal(source: &str, at: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    match bytes[at] {
        b'"' => {
            let mut j = at + 1;
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if bytes[j] == b'"' {
                    return Some(j + 1);
                }
                j += 1;
            }
            Some(bytes.len())
        }
        b'\'' => {
            // Char literal vs lifetime.
            let mut j = at + 1;
            if bytes.get(j) == Some(&b'\\') {
                j += 1;
                if bytes.get(j) == Some(&b'u') && bytes.get(j + 1) == Some(&b'{') {
                    let close = source[j..].find('}')?;
                    j += close + 1;
                } else if bytes.get(j) == Some(&b'x') {
                    j += 3;
                } else {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'\'') {
                    return Some(j + 1);
                }
                None
            } else if j < bytes.len() {
                let next = next_char(source, j);
                if bytes.get(next) == Some(&b'\'') {
                    Some(next + 1)
                } else {
                    None
                }
            } else {
                None
            }
        }
        b'r' | b'b' if left_boundary(source, at) => {
            let mut j = at + 1;
            if bytes[at] == b'b' && bytes.get(j) == Some(&b'r') {
                j += 1;
            }
            if bytes[at] == b'b' && bytes.get(j) == Some(&b'"') {
                return skip_rust_literal(source, j);
            }
            if bytes[j - 1] != b'r' {
                return None;
            }
            let mut hashes = 0usize;
            while bytes.get(j) == Some(&b'#') {
                hashes += 1;
                j += 1;
            }
            if bytes.get(j) != Some(&b'"') {
                return None;
            }
            let closer = format!("\"{}", "#".repeat(hashes));
            let content_start = j + 1;
            source[content_start..]
                .find(&closer)
                .map(|rel| content_start + rel + closer.len())
                .or(Some(bytes.len()))
        }
        _ => None,
    }
}

fn strip_python_cli_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            let end = bytes[i..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |rel| i + rel);
            blank_range(&mut out, i, end);
            i = end;
            continue;
        }
        if let Some((content_start, content_end, after, triple)) = scan_python_string(source, i) {
            let prefix_code = String::from_utf8_lossy(&out[..i]);
            let value_pos = prefix_code.trim_end().ends_with(['=', '(', ',', '[']);
            let _ = (content_start, content_end);
            if (triple && !value_pos) || bytes[i..after].contains(&b'\n') {
                blank_range(&mut out, i, after);
            }
            i = after.max(i + 1);
            continue;
        }
        i = next_char(source, i);
    }
    String::from_utf8(out).unwrap_or_else(|_| source.to_owned())
}

fn scan_python_string(source: &str, at: usize) -> Option<(usize, usize, usize, bool)> {
    let bytes = source.as_bytes();
    let mut j = at;
    if matches!(
        bytes[j],
        b'r' | b'R' | b'b' | b'B' | b'u' | b'U' | b'f' | b'F'
    ) && left_boundary(source, at)
    {
        j += 1;
        if j < bytes.len() && matches!(bytes[j], b'r' | b'R' | b'b' | b'B' | b'f' | b'F') {
            j += 1;
        }
    }
    let quote = *bytes.get(j)?;
    if !matches!(quote, b'"' | b'\'') {
        return None;
    }
    let triple = bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote);
    let content_start = j + if triple { 3 } else { 1 };
    let mut k = content_start;
    while k < bytes.len() {
        if bytes[k] == b'\\' {
            k += 2;
            continue;
        }
        if triple {
            if bytes[k] == quote
                && bytes.get(k + 1) == Some(&quote)
                && bytes.get(k + 2) == Some(&quote)
            {
                return Some((content_start, k, k + 3, true));
            }
        } else if bytes[k] == quote {
            return Some((content_start, k, k + 1, false));
        } else if bytes[k] == b'\n' {
            return Some((content_start, k, k, false));
        }
        k += 1;
    }
    Some((content_start, bytes.len(), bytes.len(), triple))
}

fn strip_c_like_comments(source: &str, language: AnchorLanguage) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let end = bytes[i..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |rel| i + rel);
            blank_range(&mut out, i, end);
            i = end;
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let end = source[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |rel| i + 2 + rel + 2);
            blank_range(&mut out, i, end);
            i = end;
            continue;
        }
        if matches!(bytes[i], b'"' | b'\'' | b'`') {
            let quote = bytes[i];
            if language == AnchorLanguage::Go && quote == b'`' {
                let end = source[i + 1..]
                    .find('`')
                    .map_or(bytes.len(), |rel| i + 1 + rel + 1);
                if bytes[i..end].contains(&b'\n') {
                    blank_range(&mut out, i, end);
                }
                i = end;
                continue;
            }
            if language == AnchorLanguage::JavaScript && quote == b'`' {
                let end = skip_js_template(bytes, i + 1);
                if bytes[i..end].contains(&b'\n') {
                    blank_range(&mut out, i, end);
                }
                i = end;
                continue;
            }
            if language == AnchorLanguage::Go && quote == b'\'' {
                i = skip_quoted(bytes, i, quote, false);
                continue;
            }
            i = skip_quoted(bytes, i, quote, true);
            continue;
        }
        i = next_char(source, i);
    }
    String::from_utf8(out).unwrap_or_else(|_| source.to_owned())
}

fn skip_quoted(bytes: &[u8], start: usize, quote: u8, stop_newline: bool) -> usize {
    let mut j = start + 1;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == quote {
            return j + 1;
        }
        if stop_newline && bytes[j] == b'\n' {
            return j;
        }
        j += 1;
    }
    bytes.len()
}

fn skip_js_template(bytes: &[u8], content_start: usize) -> usize {
    let mut j = content_start;
    let mut brace_depth = 0usize;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if brace_depth == 0 && bytes[j] == b'$' && bytes.get(j + 1) == Some(&b'{') {
            brace_depth = 1;
            j += 2;
            continue;
        }
        if brace_depth > 0 {
            match bytes[j] {
                b'{' => brace_depth += 1,
                b'}' => brace_depth -= 1,
                b'"' | b'\'' => {
                    j = skip_quoted(bytes, j, bytes[j], true);
                    continue;
                }
                _ => {}
            }
            j += 1;
            continue;
        }
        if bytes[j] == b'`' {
            return j + 1;
        }
        j += 1;
    }
    bytes.len()
}

// ---------------------------------------------------------------------------
// Extracting CodeView (code_only + literals)
// ---------------------------------------------------------------------------

fn extract_from_masked(masked: &str, language: AnchorLanguage) -> CodeView {
    let bytes = masked.as_bytes();
    let mut code = bytes.to_vec();
    let mut literals = Vec::new();
    let mut i = 0;

    if let AnchorLanguage::Other(family) = language {
        let spans = lexical::string_spans(family, masked);
        for span in spans {
            let start = span.content_start.saturating_sub(1);
            let end = (span.content_end + 1).min(masked.len());
            let raw = &masked[span.content_start..span.content_end];
            blank_range(&mut code, span.content_start, span.content_end);
            literals.push(CodeLiteral {
                start,
                end,
                value: unescape_basic(raw),
                quote: span.quote,
            });
        }
        // Also support Blood/Zig raw strings (`r"..."`) if missed by family spans.
        if family == Family::Blood {
            collect_blood_raw_literals(masked, &mut code, &mut literals);
            literals.sort_by_key(|lit| lit.start);
        }
        return CodeView {
            code_only: String::from_utf8(code).unwrap_or_default(),
            literals,
        };
    }

    while i < bytes.len() {
        match language {
            AnchorLanguage::Rust => {
                if bytes[i] == b'"' {
                    let end = skip_quoted(bytes, i, b'"', true);
                    let close = if end > i + 1 && bytes.get(end - 1) == Some(&b'"') {
                        end - 1
                    } else {
                        end
                    };
                    let val = unescape_basic(&masked[i + 1..close]);
                    blank_range(&mut code, i + 1, close);
                    literals.push(CodeLiteral {
                        start: i,
                        end,
                        value: val,
                        quote: b'"',
                    });
                    i = end;
                    continue;
                }
                if bytes[i] == b'\'' {
                    if let Some(end) = skip_rust_literal(masked, i) {
                        let close = end.saturating_sub(1);
                        let val = unescape_basic(&masked[i + 1..close]);
                        blank_range(&mut code, i + 1, close);
                        literals.push(CodeLiteral {
                            start: i,
                            end,
                            value: val,
                            quote: b'\'',
                        });
                        i = end;
                        continue;
                    }
                } else if (bytes[i] == b'r' || bytes[i] == b'b') && left_boundary(masked, i) {
                    let mut j = i + 1;
                    if bytes[i] == b'b' && bytes.get(j) == Some(&b'r') {
                        j += 1;
                    }
                    if bytes[j - 1] == b'r' {
                        let mut hashes = 0usize;
                        while bytes.get(j) == Some(&b'#') {
                            hashes += 1;
                            j += 1;
                        }
                        if bytes.get(j) == Some(&b'"') {
                            let content_start = j + 1;
                            let closer = format!("\"{}", "#".repeat(hashes));
                            if let Some(rel) = masked[content_start..].find(&closer) {
                                let content_end = content_start + rel;
                                let end = content_end + closer.len();
                                let val = masked[content_start..content_end].to_owned();
                                blank_range(&mut code, content_start, content_end);
                                literals.push(CodeLiteral {
                                    start: i,
                                    end,
                                    value: val,
                                    quote: b'"',
                                });
                                i = end;
                                continue;
                            }
                        }
                    }
                }
            }
            AnchorLanguage::Python => {
                if let Some((cs, ce, after, triple)) = scan_python_string(masked, i) {
                    let quote = masked
                        .as_bytes()
                        .get(cs.saturating_sub(1))
                        .copied()
                        .unwrap_or(b'"');
                    let is_raw = matches!(bytes[i], b'r' | b'R')
                        || (i + 1 < cs && matches!(bytes[i + 1], b'r' | b'R'));
                    let raw = &masked[cs..ce];
                    let val = if is_raw {
                        raw.to_owned()
                    } else {
                        unescape_basic(raw)
                    };
                    if !triple || cs <= ce {
                        blank_range(&mut code, cs, ce);
                    }
                    literals.push(CodeLiteral {
                        start: i,
                        end: after,
                        value: val,
                        quote,
                    });
                    i = after.max(i + 1);
                    continue;
                }
            }
            AnchorLanguage::Go => {
                if bytes[i] == b'"' {
                    let end = skip_quoted(bytes, i, b'"', true);
                    let close = if end > i + 1 && bytes.get(end - 1) == Some(&b'"') {
                        end - 1
                    } else {
                        end
                    };
                    let val = unescape_basic(&masked[i + 1..close]);
                    blank_range(&mut code, i + 1, close);
                    literals.push(CodeLiteral {
                        start: i,
                        end,
                        value: val,
                        quote: b'"',
                    });
                    i = end;
                    continue;
                }
                if bytes[i] == b'`' {
                    let end = masked[i + 1..]
                        .find('`')
                        .map_or(bytes.len(), |rel| i + 1 + rel + 1);
                    let close = if end > i + 1 && bytes.get(end - 1) == Some(&b'`') {
                        end - 1
                    } else {
                        end
                    };
                    let val = masked[i + 1..close].to_owned();
                    blank_range(&mut code, i + 1, close);
                    literals.push(CodeLiteral {
                        start: i,
                        end,
                        value: val,
                        quote: b'`',
                    });
                    i = end;
                    continue;
                }
                if bytes[i] == b'\'' {
                    let end = skip_quoted(bytes, i, b'\'', true);
                    let close = if end > i + 1 && bytes.get(end - 1) == Some(&b'\'') {
                        end - 1
                    } else {
                        end
                    };
                    let val = unescape_basic(&masked[i + 1..close]);
                    blank_range(&mut code, i + 1, close);
                    literals.push(CodeLiteral {
                        start: i,
                        end,
                        value: val,
                        quote: b'\'',
                    });
                    i = end;
                    continue;
                }
            }
            AnchorLanguage::JavaScript => {
                if matches!(bytes[i], b'"' | b'\'') {
                    let quote = bytes[i];
                    let end = skip_quoted(bytes, i, quote, true);
                    let close = if end > i + 1 && bytes.get(end - 1) == Some(&quote) {
                        end - 1
                    } else {
                        end
                    };
                    let val = unescape_basic(&masked[i + 1..close]);
                    blank_range(&mut code, i + 1, close);
                    literals.push(CodeLiteral {
                        start: i,
                        end,
                        value: val,
                        quote,
                    });
                    i = end;
                    continue;
                }
                if bytes[i] == b'`' {
                    let end = skip_js_template(bytes, i + 1);
                    let close = if end > i + 1 && bytes.get(end - 1) == Some(&b'`') {
                        end - 1
                    } else {
                        end
                    };
                    // Keep template literal interior blanked (no spoofing from template prose).
                    blank_range(&mut code, i + 1, close);
                    i = end;
                    continue;
                }
            }
            AnchorLanguage::Other(_) => unreachable!(),
        }
        i = next_char(masked, i);
    }

    CodeView {
        code_only: String::from_utf8(code).unwrap_or_default(),
        literals,
    }
}

fn collect_blood_raw_literals(masked: &str, code: &mut [u8], literals: &mut Vec<CodeLiteral>) {
    let bytes = masked.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'r' && left_boundary(masked, i) {
            let mut j = i + 1;
            let mut hashes = 0usize;
            while bytes.get(j) == Some(&b'#') {
                hashes += 1;
                j += 1;
            }
            if hashes > 0 && bytes.get(j) == Some(&b'"') {
                let cs = j + 1;
                let closer = format!("\"{}", "#".repeat(hashes));
                if let Some(rel) = masked[cs..].find(&closer) {
                    let ce = cs + rel;
                    let end = ce + closer.len();
                    if !literals.iter().any(|l| l.start <= i && i < l.end) {
                        blank_range(code, cs, ce);
                        literals.push(CodeLiteral {
                            start: i,
                            end,
                            value: masked[cs..ce].to_owned(),
                            quote: b'"',
                        });
                    }
                    i = end;
                    continue;
                }
            }
        }
        i = next_char(masked, i);
    }
}

fn unescape_basic(raw: &str) -> String {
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

// ---------------------------------------------------------------------------
// Constant / binding resolution
// ---------------------------------------------------------------------------

pub(super) fn extract_string_bindings_from_view(view: &CodeView) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let code = view.code_only.as_bytes();
    for lit in &view.literals {
        let Some(eq_pos) = prev_non_ws(code, lit.start) else {
            continue;
        };
        if code[eq_pos] != b'=' || eq_pos > 0 && code[eq_pos - 1] == b'=' {
            continue;
        }
        // Reject `==` comparisons (already handled if `=` precedes, also check after `=`).
        if code.get(eq_pos + 1) == Some(&b'=') {
            continue;
        }
        // Check Go `:=` or plain `=`, optionally after a type annotation `: T`.
        let name_end = if eq_pos > 0 && code[eq_pos - 1] == b':' {
            eq_pos - 1
        } else {
            eq_pos
        };
        if let Some(name) = ident_for_assignment(&view.code_only, name_end) {
            out.entry(name).or_insert_with(|| lit.value.clone());
        }
    }
    out
}

pub(super) fn extract_int_bindings_from_view(view: &CodeView) -> BTreeMap<String, i64> {
    let mut out = BTreeMap::new();
    let code = &view.code_only;
    let bytes = code.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'='
            && bytes.get(i + 1) != Some(&b'=')
            && (i == 0 || !matches!(bytes[i - 1], b'=' | b'!' | b'<' | b'>'))
        {
            let name_end = if i > 0 && bytes[i - 1] == b':' {
                i - 1
            } else {
                i
            };
            if let Some(name) = ident_for_assignment(code, name_end) {
                let mut j = i + 1;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if let Some((val, _)) = parse_int_literal(code, j) {
                    out.entry(name).or_insert(val);
                }
            }
        }
        i += 1;
    }
    out
}

/// Extract the LHS identifier of a constant/variable assignment ending before
/// `=`. Requires declaration keywords (`const`, `let`, `static`, `var`, `val`)
/// OR Go `:=` OR uppercase/bare assignment at statement start so attribute
/// keywords like `env = "FOO"` are ignored as bindings.
fn ident_for_assignment(code: &str, before_eq: usize) -> Option<String> {
    let lhs = code[..before_eq].trim_end();
    let line_start = lhs.rfind('\n').map_or(0, |idx| idx + 1);
    let stmt = lhs[line_start..].trim_start();
    // Skip attribute bodies.
    if stmt.starts_with("#[") || stmt.starts_with("@") {
        return None;
    }
    // Strip optional type annotation: `NAME: Type` (Rust/Python/TS) or `NAME Type` (Go).
    let lhs_no_type = if let Some(colon) = lhs[line_start..].rfind(':') {
        let abs = line_start + colon;
        // Make sure it's not `::`.
        if abs > 0 && lhs.as_bytes()[abs - 1] == b':' {
            lhs
        } else {
            lhs[..abs].trim_end()
        }
    } else {
        lhs
    };
    let bytes = lhs_no_type.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    if start == end {
        return None;
    }
    let name = &lhs_no_type[start..end];
    // Handle `let mut NAME = ...` or `const NAME Type = ...`.
    let before_name = lhs_no_type[..start].trim_end();
    let is_go_short = code.as_bytes().get(before_eq) == Some(&b':');
    let last_word = before_name
        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .unwrap_or("");
    let decl_kw = matches!(
        last_word,
        "const" | "let" | "mut" | "static" | "var" | "val" | "pub" | "export"
    );
    let bare_stmt = before_name.is_empty()
        || before_name.ends_with([';', '{', '}'])
        || before_name.ends_with('\n');
    let go_typed = matches!(
        before_name.split_whitespace().next().unwrap_or(""),
        "const" | "var"
    );
    if decl_kw || is_go_short || bare_stmt {
        return Some(name.to_owned());
    }
    if go_typed {
        // e.g. `const ENV_KEY string = "FOO"`
        let mut parts = before_name.split_whitespace();
        let _kw = parts.next()?;
        let var_name = parts.next()?;
        if var_name.bytes().all(is_ident_byte) {
            return Some(var_name.to_owned());
        }
    }
    None
}

// ---------------------------------------------------------------------------
