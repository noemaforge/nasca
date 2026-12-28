//! JavaScript/TypeScript declaration and module import analysis.

use super::*;

// ---------------------------------------------------------------------------
// Declarations, imports, and handler definitions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DeclKind {
    App,
    Router,
    Import,
    Function,
    Other,
}

#[derive(Debug, Clone, Default)]
pub(super) struct DeclAnalysis {
    pub(super) decls: HashMap<String, DeclKind>,
    pub(super) express_names: HashSet<String>,
    pub(super) router_ctors: HashSet<String>,
    pub(super) exported_names: HashSet<String>,
}

pub(super) fn collect_decls(lex: &Lexed) -> DeclAnalysis {
    let mut analysis = DeclAnalysis::default();
    analysis.express_names.insert("express".to_owned());
    analysis.router_ctors.insert("Router".to_owned());
    collect_module_imports(lex, &mut analysis);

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
        let word = &masked[start..i];
        if start > 0 && bytes[start - 1] == b'.' {
            continue;
        }
        if matches!(word, "const" | "let" | "var") {
            let exported = preceded_by_export(masked, start);
            let name_start = skip_ws(masked, i);
            if name_start >= bytes.len() || !is_js_ident_start(bytes[name_start]) {
                continue;
            }
            let mut name_end = name_start + 1;
            while name_end < bytes.len() && is_js_ident_byte(bytes[name_end]) {
                name_end += 1;
            }
            let name = masked[name_start..name_end].to_owned();
            if let Some(eq) = find_top_level_assign(masked, name_end) {
                let init = skip_ws(masked, eq + 1);
                let kind = classify_initializer(lex, &analysis, init);
                // First declaration wins. A later `router = otherRouter`
                // reassignment is not modelled, so the name keeps the kind of
                // its first binding: a documented over-approximation that can
                // only union mount prefixes, never drop a router.
                analysis.decls.entry(name.clone()).or_insert(kind);
                if exported {
                    analysis.exported_names.insert(name);
                }
            }
            i = name_end;
        } else if word == "function" {
            let name_start = skip_ws(masked, i);
            if name_start < bytes.len() && is_js_ident_start(bytes[name_start]) {
                let mut name_end = name_start + 1;
                while name_end < bytes.len() && is_js_ident_byte(bytes[name_end]) {
                    name_end += 1;
                }
                let name = masked[name_start..name_end].to_owned();
                let exported = preceded_by_export(masked, start);
                analysis
                    .decls
                    .entry(name.clone())
                    .or_insert(DeclKind::Function);
                if exported {
                    analysis.exported_names.insert(name);
                }
                i = name_end;
            }
        } else if word == "class" {
            let name_start = skip_ws(masked, i);
            if name_start < bytes.len() && is_js_ident_start(bytes[name_start]) {
                let mut name_end = name_start + 1;
                while name_end < bytes.len() && is_js_ident_byte(bytes[name_end]) {
                    name_end += 1;
                }
                let name = masked[name_start..name_end].to_owned();
                analysis.decls.entry(name).or_insert(DeclKind::Other);
                i = name_end;
            }
        }
    }
    collect_exports(lex, &mut analysis);
    analysis
}

pub(super) fn preceded_by_export(masked: &str, keyword_start: usize) -> bool {
    let bytes = masked.as_bytes();
    let mut j = keyword_start;
    while j > 0 && bytes[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    let end = j;
    while j > 0 && is_js_ident_byte(bytes[j - 1]) {
        j -= 1;
    }
    j < end && &masked[j..end] == "export"
}

pub(super) fn find_top_level_assign(masked: &str, from: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut depth = 0i32;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'<' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'=' => {}
            b'>' if depth > 0 => depth -= 1,
            b';' | b'\n' | b'\r' if depth == 0 => return None,
            b'=' if depth == 0
                && bytes.get(i + 1) != Some(&b'=')
                && bytes.get(i + 1) != Some(&b'>')
                && bytes.get(i.wrapping_sub(1)) != Some(&b'=') =>
            {
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

pub(super) fn add_name_from_assignment_prefix(prefix: &str, analysis: &mut DeclAnalysis) {
    let Some(eq) = prefix.rfind('=') else {
        return;
    };
    let before = prefix[..eq].trim_end();
    if let Some(open) = before.find('{') {
        let Some(close) = before.rfind('}') else {
            return;
        };
        if close > open {
            let inside = &before[open + 1..close];
            for part in inside.split(',') {
                let entry = part.trim();
                if entry.is_empty() {
                    continue;
                }
                let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
                let bound = entry
                    .rsplit(" as ")
                    .next()
                    .or_else(|| entry.rsplit(':').next())
                    .unwrap_or(entry)
                    .trim();
                if is_simple_js_ident(bound) {
                    analysis.router_ctors.insert(bound.to_owned());
                    analysis.decls.insert(bound.to_owned(), DeclKind::Import);
                }
            }
        }
        return;
    }
    let bytes = before.as_bytes();
    let mut j = before.len();
    while j > 0 && !is_js_ident_byte(bytes[j - 1]) {
        j -= 1;
    }
    let end = j;
    while j > 0 && is_js_ident_byte(bytes[j - 1]) {
        j -= 1;
    }
    if j < end {
        let name = &before[j..end];
        if is_simple_js_ident(name) && !matches!(name, "const" | "let" | "var" | "import") {
            analysis.express_names.insert(name.to_owned());
            analysis.decls.insert(name.to_owned(), DeclKind::Import);
        }
    }
}

pub(super) fn collect_module_imports(lex: &Lexed, analysis: &mut DeclAnalysis) {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    // `require('express')` assignments and destructuring.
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
        if &masked[start..i] != "require" || (start > 0 && bytes[start - 1] == b'.') {
            continue;
        }
        let open = skip_ws(&lex.no_comments, i);
        if bytes.get(open) != Some(&b'(') {
            continue;
        }
        let lit_pos = skip_ws(&lex.no_comments, open + 1);
        let Some(lit) = lex_string_at(lex, lit_pos) else {
            continue;
        };
        if lit.value.as_deref() != Some("express") {
            continue;
        }
        let after_lit = skip_ws(masked, lit.end);
        let after_call = if bytes.get(after_lit) == Some(&b')') {
            after_lit + 1
        } else {
            continue;
        };
        let after_call = skip_ws(masked, after_call);
        let is_router_chain = bytes.get(after_call) == Some(&b'.')
            && starts_with_keyword(masked, skip_ws(masked, after_call + 1), "Router");
        let stmt_start = masked[..start]
            .rfind([';', '\n', '\r'])
            .map_or(0, |idx| idx + 1);
        let prefix = &masked[stmt_start..start];
        if !is_router_chain {
            add_name_from_assignment_prefix(prefix, analysis);
        } else if let Some(router_open) = masked[after_call..].find('(') {
            let _ = router_open;
            // `require('express').Router()` assigned to a name.
            add_router_chain_assignment(prefix, analysis);
        }
    }
    // ES import declarations mentioning express.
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
        if &masked[start..i] != "import" || (start > 0 && bytes[start - 1] == b'.') {
            continue;
        }
        let mut p = skip_ws(masked, i);
        if starts_with_keyword(masked, p, "type") {
            continue;
        }
        let clause_start = p;
        let mut from_pos = None;
        let mut stmt_end = bytes.len();
        while p < bytes.len() {
            if bytes[p] == b';' {
                stmt_end = p + 1;
                break;
            }
            if bytes[p] == b'\n' {
                let next = skip_ws(masked, p + 1);
                if !matches!(
                    bytes.get(next),
                    Some(b'{' | b'*' | b',' | b'}' | b'\'' | b'"')
                ) {
                    stmt_end = p + 1;
                    break;
                }
            }
            if bytes[p].is_ascii_alphabetic() || bytes[p] == b'_' || bytes[p] == b'$' {
                let word_start = p;
                p += 1;
                while p < bytes.len() && is_js_ident_byte(bytes[p]) {
                    p += 1;
                }
                if &masked[word_start..p] == "from" {
                    from_pos = Some(word_start);
                    break;
                }
                continue;
            }
            if matches!(bytes[p], b'\'' | b'"' | b'`')
                && let Some(string) = lex_string_at(lex, p)
            {
                p = string.end;
                continue;
            }
            p += 1;
        }
        let Some(from_pos) = from_pos else {
            i = stmt_end.max(i);
            continue;
        };
        let literal_pos = skip_ws(&lex.no_comments, from_pos + "from".len());
        let Some(lit) = lex_string_at(lex, literal_pos) else {
            i = stmt_end.max(i);
            continue;
        };
        let mut end = lit.end;
        while end < bytes.len() && bytes[end] != b';' && bytes[end] != b'\n' {
            end += 1;
        }
        if bytes.get(end) == Some(&b';') {
            end += 1;
        }
        let clause = &masked[clause_start..from_pos];
        let clause = clause.trim();
        if lit.value.as_deref() != Some("express") {
            if let Some(open) = clause.find('{') {
                let before = clause[..open].trim().trim_end_matches(',').trim();
                if !before.is_empty() {
                    if let Some(rest) = before.strip_prefix('*') {
                        let alias = rest.trim().strip_prefix("as").map(str::trim);
                        if let Some(alias) = alias.filter(|name| is_simple_js_ident(name)) {
                            analysis.decls.insert(alias.to_owned(), DeclKind::Import);
                        }
                    } else if is_simple_js_ident(before) {
                        analysis.decls.insert(before.to_owned(), DeclKind::Import);
                    }
                }
                if let Some(close) = clause.rfind('}') {
                    let inside = &clause[open + 1..close];
                    for part in inside.split(',') {
                        let entry = part.trim();
                        if entry.is_empty() {
                            continue;
                        }
                        let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
                        let mut pieces = entry.split_whitespace();
                        let imported = pieces.next().unwrap_or("");
                        let bound = if pieces.next() == Some("as") {
                            pieces.next().unwrap_or(imported)
                        } else {
                            imported
                        };
                        if is_simple_js_ident(bound) {
                            analysis.decls.insert(bound.to_owned(), DeclKind::Import);
                        }
                    }
                }
            } else if let Some(rest) = clause.strip_prefix('*') {
                let alias = rest.trim().strip_prefix("as").map(str::trim);
                if let Some(alias) = alias.filter(|name| is_simple_js_ident(name)) {
                    analysis.decls.insert(alias.to_owned(), DeclKind::Import);
                }
            } else if let Some(first) = clause.split(',').next() {
                let name = first.trim();
                if is_simple_js_ident(name) {
                    analysis.decls.insert(name.to_owned(), DeclKind::Import);
                }
            }
        } else {
            if let Some(open) = clause.find('{') {
                let before = clause[..open].trim().trim_end_matches(',').trim();
                if !before.is_empty() {
                    if let Some(rest) = before.strip_prefix("*") {
                        let alias = rest.trim().strip_prefix("as").map(str::trim);
                        if let Some(alias) = alias.filter(|name| is_simple_js_ident(name)) {
                            analysis.express_names.insert(alias.to_owned());
                            analysis.decls.insert(alias.to_owned(), DeclKind::Import);
                        }
                    } else if is_simple_js_ident(before) {
                        analysis.express_names.insert(before.to_owned());
                        analysis.decls.insert(before.to_owned(), DeclKind::Import);
                    }
                }
                if let Some(close) = clause.rfind('}') {
                    let inside = &clause[open + 1..close];
                    for part in inside.split(',') {
                        let entry = part.trim();
                        if entry.is_empty() {
                            continue;
                        }
                        let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
                        let mut pieces = entry.split_whitespace();
                        let imported = pieces.next().unwrap_or("");
                        let bound = if pieces.next() == Some("as") {
                            pieces.next().unwrap_or(imported)
                        } else {
                            imported
                        };
                        if imported == "Router" && is_simple_js_ident(bound) {
                            analysis.router_ctors.insert(bound.to_owned());
                            analysis.decls.insert(bound.to_owned(), DeclKind::Import);
                        } else if is_simple_js_ident(bound) {
                            analysis.decls.insert(bound.to_owned(), DeclKind::Import);
                        }
                    }
                }
            } else if let Some(rest) = clause.strip_prefix("*") {
                let alias = rest.trim().strip_prefix("as").map(str::trim);
                if let Some(alias) = alias.filter(|name| is_simple_js_ident(name)) {
                    analysis.express_names.insert(alias.to_owned());
                    analysis.decls.insert(alias.to_owned(), DeclKind::Import);
                }
            } else if let Some(first) = clause.split(',').next() {
                let name = first.trim();
                if is_simple_js_ident(name) {
                    analysis.express_names.insert(name.to_owned());
                    analysis.decls.insert(name.to_owned(), DeclKind::Import);
                }
            }
        }
        i = end.max(i);
    }
}

pub(super) fn add_router_chain_assignment(prefix: &str, analysis: &mut DeclAnalysis) {
    let Some(eq) = prefix.rfind('=') else {
        return;
    };
    let before = prefix[..eq].trim_end();
    let bytes = before.as_bytes();
    let mut j = before.len();
    while j > 0 && !is_js_ident_byte(bytes[j - 1]) {
        j -= 1;
    }
    let end = j;
    while j > 0 && is_js_ident_byte(bytes[j - 1]) {
        j -= 1;
    }
    if j < end {
        let name = &before[j..end];
        if is_simple_js_ident(name) && !matches!(name, "const" | "let" | "var") {
            analysis.decls.insert(name.to_owned(), DeclKind::Router);
        }
    }
}
