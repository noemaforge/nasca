//! Export tracking, initializer classification, and handler declaration scanning.

use super::*;

pub(super) fn collect_exports(lex: &Lexed, analysis: &mut DeclAnalysis) {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        if start > 0 && bytes[start - 1] == b'.' {
            continue;
        }
        match &masked[start..i] {
            "export" => {
                let after = skip_ws(masked, i);
                if starts_with_keyword(masked, after, "default") {
                    let value = skip_ws(masked, after + "default".len());
                    if starts_with_keyword(masked, value, "function")
                        || starts_with_keyword(masked, value, "class")
                    {
                        continue;
                    }
                    record_exported_value(masked, value, analysis);
                } else if bytes.get(after) == Some(&b'=')
                    && bytes.get(after + 1) != Some(&b'=')
                    && bytes.get(after + 1) != Some(&b'>')
                {
                    let value = skip_ws(masked, after + 1);
                    record_exported_value(masked, value, analysis);
                } else if bytes.get(after) == Some(&b'{')
                    && let Some(close) = find_matching_masked(masked, after, b'{', b'}')
                {
                    let inside = &masked[after + 1..close];
                    for part in inside.split(',') {
                        let entry = part.trim();
                        if entry.is_empty() {
                            continue;
                        }
                        let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
                        let local = entry.split_whitespace().next().unwrap_or(entry);
                        if is_simple_js_ident(local) {
                            analysis.exported_names.insert(local.to_owned());
                        }
                    }
                    i = close + 1;
                }
            }
            "module" => {
                let after = skip_ws(masked, i);
                if bytes.get(after) == Some(&b'.') {
                    let prop = skip_ws(masked, after + 1);
                    if starts_with_keyword(masked, prop, "exports") {
                        record_export_assignment(masked, prop + "exports".len(), analysis);
                    }
                }
            }
            "exports" => {
                let after = skip_ws(masked, i);
                if bytes.get(after) == Some(&b'.') {
                    let prop = skip_ws(masked, after + 1);
                    if let Some((_, prop_end)) = parse_ident_at(masked, prop) {
                        record_export_assignment(masked, prop_end, analysis);
                    }
                } else if bytes.get(after) == Some(&b'[') {
                    record_export_assignment(masked, after, analysis);
                }
            }
            _ => {}
        }
    }
}

pub(super) fn record_export_assignment(masked: &str, from: usize, analysis: &mut DeclAnalysis) {
    let bytes = masked.as_bytes();
    let mut pos = skip_ws(masked, from);
    if bytes.get(pos) == Some(&b'[') {
        let Some(close) = find_matching_masked(masked, pos, b'[', b']') else {
            return;
        };
        pos = skip_ws(masked, close + 1);
    }
    if bytes.get(pos) == Some(&b'=')
        && bytes.get(pos + 1) != Some(&b'=')
        && bytes.get(pos + 1) != Some(&b'>')
    {
        let value = skip_ws(masked, pos + 1);
        record_exported_value(masked, value, analysis);
    }
}

pub(super) fn record_exported_value(masked: &str, value: usize, analysis: &mut DeclAnalysis) {
    let bytes = masked.as_bytes();
    if bytes.get(value) == Some(&b'{') {
        collect_object_export_bindings(masked, value, analysis);
    } else if let Some((name, _)) = parse_ident_at(masked, value) {
        analysis.exported_names.insert(name);
    }
}

pub(super) fn collect_object_export_bindings(
    masked: &str,
    open: usize,
    analysis: &mut DeclAnalysis,
) {
    let Some(close) = find_matching_masked(masked, open, b'{', b'}') else {
        return;
    };
    for (start, end) in split_top_level_masked(masked, open + 1, close) {
        let (start, end) = trim_range(masked, start, end);
        if start >= end {
            continue;
        }
        let entry = trim_whitespace_slice(masked, start, end);
        let entry = entry.strip_prefix("...").unwrap_or(entry).trim();
        if entry.is_empty() {
            continue;
        }
        let value = if let Some(colon) = top_level_colon(entry) {
            entry[colon + 1..].trim()
        } else {
            entry
        };
        if is_simple_js_ident(value) {
            analysis.exported_names.insert(value.to_owned());
        }
    }
}

pub(super) fn top_level_colon(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

pub(super) fn parse_ident_at(text: &str, idx: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    if idx >= bytes.len() || !is_js_ident_start(bytes[idx]) {
        return None;
    }
    let mut end = idx + 1;
    while end < bytes.len() && is_js_ident_byte(bytes[end]) {
        end += 1;
    }
    Some((text[idx..end].to_owned(), end))
}

pub(super) fn lex_string_at(lex: &Lexed, idx: usize) -> Option<&JsString> {
    lex.strings
        .iter()
        .find(|literal| literal.start == idx && literal.value.is_some())
}

pub(super) fn find_dotted_call(masked: &str, start: usize) -> Option<(Vec<String>, usize)> {
    let bytes = masked.as_bytes();
    let mut pos = skip_ws(masked, start);
    let (first, mut end) = parse_ident_at(masked, pos)?;
    let mut parts = vec![first];
    loop {
        let dot = skip_ws(masked, end);
        if bytes.get(dot) != Some(&b'.') {
            break;
        }
        let next = skip_ws(masked, dot + 1);
        let Some((part, part_end)) = parse_ident_at(masked, next) else {
            break;
        };
        parts.push(part);
        end = part_end;
    }
    pos = skip_ws(masked, end);
    if bytes.get(pos) == Some(&b'(') {
        Some((parts, pos))
    } else {
        None
    }
}

pub(super) fn classify_initializer(lex: &Lexed, analysis: &DeclAnalysis, init: usize) -> DeclKind {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    if init >= bytes.len() {
        return DeclKind::Other;
    }
    let pos = skip_ws(masked, init);
    if starts_with_keyword(masked, pos, "require") {
        let open = skip_ws(masked, pos + "require".len());
        if bytes.get(open) == Some(&b'(')
            && let lit_pos = skip_ws(&lex.no_comments, open + 1)
            && let Some(lit) = lex_string_at(lex, lit_pos)
            && lit.value.as_deref() == Some("express")
            && let Some(close) = find_matching_masked(masked, open, b'(', b')')
        {
            let mut after = skip_ws(masked, close + 1);
            if bytes.get(after) == Some(&b'.') {
                let prop = skip_ws(masked, after + 1);
                if starts_with_keyword(masked, prop, "Router") {
                    return DeclKind::Router;
                }
                if let Some((name, end)) = parse_ident_at(masked, prop)
                    && name == "default"
                {
                    after = skip_ws(masked, end);
                }
            }
            if bytes.get(after) == Some(&b'(') {
                return DeclKind::App;
            }
        }
        return DeclKind::Import;
    }
    // Function/class/arrow expressions are checked before dotted calls: for
    // `const pick = function () { ... }` the word `function` is followed by
    // `(`, which `find_dotted_call` would otherwise read as a call to a
    // non-router and classify as `Other`.
    if starts_with_keyword(masked, pos, "function")
        || starts_with_keyword(masked, pos, "class")
        || starts_arrow_function(masked, pos).is_some()
        || starts_with_keyword(masked, pos, "async")
            && starts_with_keyword(masked, skip_ws(masked, pos + "async".len()), "function")
    {
        return DeclKind::Function;
    }
    if let Some((parts, _call_pos)) = find_dotted_call(masked, pos) {
        if parts.len() == 1 {
            if analysis.express_names.contains(&parts[0]) {
                return DeclKind::App;
            }
            if analysis.router_ctors.contains(&parts[0]) {
                return DeclKind::Router;
            }
        } else if parts.last().is_some_and(|part| part == "Router")
            && parts
                .first()
                .is_some_and(|first| analysis.express_names.contains(first))
        {
            return DeclKind::Router;
        } else if parts.last().is_some_and(|part| part == "default")
            && parts
                .first()
                .is_some_and(|first| analysis.express_names.contains(first))
        {
            return DeclKind::App;
        }
        return DeclKind::Other;
    }
    if starts_with_keyword(masked, pos, "require") {
        return DeclKind::Import;
    }
    DeclKind::Other
}

pub(super) fn starts_arrow_function(masked: &str, init: usize) -> Option<(usize, usize)> {
    let bytes = masked.as_bytes();
    let mut p = skip_ws(masked, init);
    if starts_with_keyword(masked, p, "async") {
        p = skip_ws(masked, p + "async".len());
    }
    if p >= bytes.len() {
        return None;
    }
    let param_close = if bytes[p] == b'(' {
        p = find_matching_masked(masked, p, b'(', b')')?;
        p
    } else if is_js_ident_start(bytes[p]) {
        let (_, end) = parse_ident_at(masked, p)?;
        end - 1
    } else {
        return None;
    };
    let mut q = skip_ws(masked, param_close + 1);
    if bytes.get(q) == Some(&b':') {
        q = find_arrow_after_type(masked, q + 1)?;
    }
    if masked.get(q..q + 2) == Some("=>") {
        Some((q, q + 2))
    } else {
        None
    }
}

pub(super) fn find_arrow_after_type(masked: &str, from: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut depth = 0i32;
    let mut i = from;
    while i + 1 < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if bytes[i + 1] == b'>' && depth == 0 => return Some(i),
            b';' if depth == 0 => return None,
            b'\n' if depth == 0 => {
                let next = skip_ws(masked, i + 1);
                if !matches!(
                    bytes.get(next),
                    Some(b'|' | b'&' | b')' | b']' | b'}' | b'=')
                ) {
                    return None;
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

pub(super) fn find_body_end(masked: &str, arrow_end: usize) -> usize {
    let bytes = masked.as_bytes();
    let body_start = skip_ws(masked, arrow_end);
    if bytes.get(body_start) == Some(&b'{')
        && let Some(close) = find_matching_masked(masked, body_start, b'{', b'}')
    {
        return close + 1;
    }
    let mut depth = 0i32;
    let mut i = body_start;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b';' if depth == 0 => return i + 1,
            b'\n' if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

#[derive(Clone)]
pub(super) struct HandlerDecl {
    pub(super) start: usize,
    /// First byte of the function body: the `{` for block bodies, or the
    /// expression start for concise arrow bodies.
    pub(super) body_open: usize,
    pub(super) body_end: usize,
    /// True when the body is a braced block (returns are scanned inside it);
    /// false for a concise arrow body whose whole expression is returned.
    pub(super) block_body: bool,
    pub(super) citation: Citation,
}

pub(super) fn scan_handler_decls(
    lex: &Lexed,
    lines: &LineMap,
    rel: &str,
) -> HashMap<String, HandlerDecl> {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut handlers = HashMap::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        let word = &masked[start..i];
        if start > 0 && bytes[start - 1] == b'.' {
            continue;
        }
        if word == "function" {
            let mut p = skip_ws(masked, i);
            if bytes.get(p) == Some(&b'*') {
                p = skip_ws(masked, p + 1);
            }
            let Some((name, name_end)) = parse_ident_at(masked, p) else {
                continue;
            };
            let mut q = skip_ws(masked, name_end);
            if bytes.get(q) == Some(&b'<')
                && let Some(close) = find_matching_ts_angle_masked(masked, q)
            {
                q = skip_ws(masked, close + 1);
            }
            if bytes.get(q) != Some(&b'(') {
                continue;
            }
            let Some(param_close) = find_matching_masked(masked, q, b'(', b')') else {
                continue;
            };
            let Some(body_open) = find_body_open(masked, param_close + 1) else {
                continue;
            };
            let Some(body_close) = find_matching_masked(masked, body_open, b'{', b'}') else {
                continue;
            };
            let citation =
                lines.citation(rel, lines.line_index(start), lines.line_index(body_open));
            handlers.entry(name).or_insert(HandlerDecl {
                start,
                body_open,
                body_end: body_close + 1,
                block_body: true,
                citation,
            });
            i = body_close + 1;
            continue;
        }
        if matches!(word, "const" | "let" | "var") {
            let name_start = skip_ws(masked, i);
            let Some((name, name_end)) = parse_ident_at(masked, name_start) else {
                continue;
            };
            let mut q = name_end;
            // Skip an optional TypeScript type annotation before `=`.
            if bytes.get(skip_ws(masked, q)) == Some(&b':') {
                q = skip_ws(masked, q) + 1;
                let mut depth = 0i32;
                while q < bytes.len() {
                    match bytes[q] {
                        b'(' | b'[' | b'{' => depth += 1,
                        b')' | b']' | b'}' => depth -= 1,
                        b'<' => depth += 1,
                        b'>' if q > 0 && bytes[q - 1] == b'=' => {}
                        b'>' if depth > 0 => depth -= 1,
                        b'=' if depth == 0 && bytes.get(q + 1) == Some(&b'>') => {}
                        b'=' if depth == 0 => break,
                        b';' | b'\n' if depth == 0 => break,
                        _ => {}
                    }
                    q += 1;
                }
            }
            let Some(eq) = find_top_level_assign(masked, name_end) else {
                continue;
            };
            let init = skip_ws(masked, eq + 1);
            let parsed = if starts_with_keyword(masked, init, "function")
                || starts_with_keyword(masked, init, "async")
                    && starts_with_keyword(
                        masked,
                        skip_ws(masked, skip_ws(masked, init) + "async".len()),
                        "function",
                    ) {
                parse_named_function_expr(masked, init).map(
                    |(sig_start, body_open, body_end, cite_end)| {
                        (sig_start, cite_end, body_open, body_end, true)
                    },
                )
            } else {
                starts_arrow_function(masked, init).map(|(arrow_start, arrow_end)| {
                    let body_open = skip_ws(masked, arrow_end);
                    let block_body = bytes.get(body_open) == Some(&b'{');
                    let body_end = find_body_end(masked, arrow_end);
                    (arrow_start, arrow_end, body_open, body_end, block_body)
                })
            };
            if let Some((sig_start, cite_end, body_open, body_end, block_body)) = parsed {
                let citation = lines.citation(
                    rel,
                    lines.line_index(start),
                    lines.line_index(cite_end.saturating_sub(1).max(sig_start)),
                );
                handlers.entry(name).or_insert(HandlerDecl {
                    start,
                    body_open,
                    body_end,
                    block_body,
                    citation,
                });
                i = body_end.max(i);
                continue;
            }
        }
    }
    handlers
}

pub(super) fn parse_named_function_expr(
    masked: &str,
    init: usize,
) -> Option<(usize, usize, usize, usize)> {
    let bytes = masked.as_bytes();
    let mut p = skip_ws(masked, init);
    if starts_with_keyword(masked, p, "async") {
        p = skip_ws(masked, p + "async".len());
    }
    if !starts_with_keyword(masked, p, "function") {
        return None;
    }
    p = skip_ws(masked, p + "function".len());
    if bytes.get(p) == Some(&b'*') {
        p = skip_ws(masked, p + 1);
    }
    if let Some((_, end)) = parse_ident_at(masked, p) {
        p = skip_ws(masked, end);
    }
    if bytes.get(p) == Some(&b'<')
        && let Some(close) = find_matching_ts_angle_masked(masked, p)
    {
        p = skip_ws(masked, close + 1);
    }
    if bytes.get(p) != Some(&b'(') {
        return None;
    }
    let close = find_matching_masked(masked, p, b'(', b')')?;
    let body_open = find_body_open(masked, close + 1)?;
    let body_close = find_matching_masked(masked, body_open, b'{', b'}')?;
    Some((init, body_open, body_close + 1, body_open))
}

pub(super) fn find_body_open(masked: &str, from: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut depth = 0i32;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'{' if depth <= 0 => return Some(i),
            b';' if depth <= 0 => return None,
            _ => {}
        }
        i += 1;
    }
    None
}
