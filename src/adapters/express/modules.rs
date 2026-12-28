//! Module import/export bindings for cross-file router resolution.

use super::*;

// ---------------------------------------------------------------------------
// Module import/export bindings (cross-file router resolution)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ImportedName {
    Default,
    Named(String),
    Namespace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ImportBinding {
    pub(super) specifier: String,
    pub(super) imported: ImportedName,
}

/// What an exported name refers to inside its defining module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ExportBinding {
    /// A local declaration (`export default router`, `module.exports = router`).
    Local(String),
    /// An object export (`module.exports = { router, api: other }`); the
    /// values are local names and the object itself is ambiguous as a router.
    Object(Vec<String>),
    /// An inline expression (arrow factory, function expression, call).
    Inline(usize),
    /// `export { x } from './module'`.
    ReExport {
        specifier: String,
        imported: ImportedName,
    },
    /// Recognized but not statically resolvable.
    Unresolved,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ModuleExports {
    pub(super) default: Option<ExportBinding>,
    pub(super) named: HashMap<String, ExportBinding>,
    /// Every local name an export can reach (fail-closed bookkeeping).
    pub(super) exported_locals: HashSet<String>,
}

pub(super) fn collect_import_bindings(lex: &Lexed) -> HashMap<String, ImportBinding> {
    let mut bindings = HashMap::new();
    collect_require_bindings(lex, &mut bindings);
    collect_esm_import_bindings(lex, &mut bindings);
    bindings
}

pub(super) fn collect_require_bindings(lex: &Lexed, out: &mut HashMap<String, ImportBinding>) {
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
        if &masked[start..i] != "require" || (start > 0 && bytes[start - 1] == b'.') {
            continue;
        }
        let open = skip_ws(&lex.no_comments, i);
        if bytes.get(open) != Some(&b'(') {
            continue;
        }
        let lit_pos = skip_ws(&lex.no_comments, open + 1);
        let Some(literal) = lex_string_at(lex, lit_pos) else {
            continue;
        };
        let Some(specifier) = literal.value.clone() else {
            continue;
        };
        if !(specifier.starts_with("./") || specifier.starts_with("../")) {
            continue;
        }
        let Some(close) = find_matching_masked(masked, open, b'(', b')') else {
            continue;
        };
        let mut after = skip_ws(masked, close + 1);
        let mut prop: Option<String> = None;
        if bytes.get(after) == Some(&b'.')
            && let Some((name, end)) = parse_ident_at(masked, skip_ws(masked, after + 1))
        {
            prop = Some(name);
            after = end;
        }
        let _ = after;
        let stmt_start = masked[..start]
            .rfind([';', '\n', '\r'])
            .map_or(0, |idx| idx + 1);
        let prefix = &masked[stmt_start..start];
        let Some(eq) = prefix.rfind('=') else {
            continue;
        };
        if prefix.as_bytes().get(eq + 1) == Some(&b'=') {
            continue;
        }
        let pattern = strip_decl_keyword(prefix[..eq].trim());
        if let Some(prop) = prop {
            if let Some(name) = simple_pattern_name(pattern) {
                out.entry(name).or_insert(ImportBinding {
                    specifier,
                    imported: ImportedName::Named(prop),
                });
            }
            i = close + 1;
            continue;
        }
        if let Some(inside) = object_pattern_inside(pattern) {
            for entry in inside.split(',') {
                let entry = entry.trim();
                if entry.is_empty() {
                    continue;
                }
                let entry = entry.trim_start_matches("...").trim();
                let (imported, bound) = match entry.split_once(':') {
                    Some((key, value)) => (key.trim(), value.trim()),
                    None => (entry, entry),
                };
                let bound = simple_pattern_name(bound).unwrap_or_default();
                if is_simple_js_ident(imported) && !bound.is_empty() {
                    out.entry(bound).or_insert(ImportBinding {
                        specifier: specifier.clone(),
                        imported: ImportedName::Named(imported.to_owned()),
                    });
                }
            }
            i = close + 1;
            continue;
        }
        if let Some(name) = simple_pattern_name(pattern) {
            out.entry(name).or_insert(ImportBinding {
                specifier,
                imported: ImportedName::Default,
            });
        }
        i = close + 1;
    }
}

pub(super) fn strip_decl_keyword(pattern: &str) -> &str {
    let pattern = pattern.trim();
    for keyword in ["const", "let", "var"] {
        if let Some(rest) = pattern.strip_prefix(keyword)
            && rest.starts_with(char::is_whitespace)
        {
            return rest.trim();
        }
    }
    pattern
}

pub(super) fn simple_pattern_name(pattern: &str) -> Option<String> {
    let pattern = pattern.trim();
    let name = pattern
        .split([':', '?', '='])
        .next()
        .unwrap_or(pattern)
        .trim();
    is_simple_js_ident(name).then(|| name.to_owned())
}

pub(super) fn object_pattern_inside(pattern: &str) -> Option<&str> {
    let pattern = pattern.trim();
    if !pattern.starts_with('{') {
        return None;
    }
    let close = pattern.find('}')?;
    Some(&pattern[1..close])
}

pub(super) fn collect_esm_import_bindings(lex: &Lexed, out: &mut HashMap<String, ImportBinding>) {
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
        if &masked[start..i] != "import" || (start > 0 && bytes[start - 1] == b'.') {
            continue;
        }
        let clause_start = skip_ws(masked, i);
        if matches!(bytes.get(clause_start), Some(b'(' | b'.')) {
            continue; // dynamic import / import.meta
        }
        let mut p = clause_start;
        let mut from_pos = None;
        while p < bytes.len() {
            if matches!(bytes[p], b';' | b'\n') {
                break;
            }
            if is_js_ident_start(bytes[p]) {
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
            continue;
        };
        let lit_pos = skip_ws(&lex.no_comments, from_pos + "from".len());
        let Some(literal) = lex_string_at(lex, lit_pos) else {
            continue;
        };
        let Some(specifier) = literal.value.clone() else {
            continue;
        };
        if !(specifier.starts_with("./") || specifier.starts_with("../")) {
            continue;
        }
        let clause = masked[clause_start..from_pos].trim();
        parse_esm_import_clause(clause, &specifier, out);
    }
}

pub(super) fn parse_esm_import_clause(
    clause: &str,
    specifier: &str,
    out: &mut HashMap<String, ImportBinding>,
) {
    let mut rest = clause.trim();
    // `import type { Foo } from ...` / `import type Foo from ...`: the
    // declaration-level `type` modifier applies to every binding.
    if let Some(after) = rest.strip_prefix("type")
        && after.starts_with(char::is_whitespace)
    {
        rest = after.trim();
    }
    if rest.is_empty() {
        return;
    }
    if !rest.starts_with('{') && !rest.starts_with('*') {
        let (first, tail) = split_first_import_clause(rest);
        let name = first.trim();
        let name = name.strip_prefix("type ").unwrap_or(name).trim();
        if is_simple_js_ident(name) {
            out.entry(name.to_owned()).or_insert(ImportBinding {
                specifier: specifier.to_owned(),
                imported: ImportedName::Default,
            });
        }
        rest = tail.trim();
    }
    if let Some(namespace) = rest.strip_prefix('*') {
        let alias = namespace.trim().strip_prefix("as").map(str::trim);
        if let Some(alias) = alias.filter(|name| is_simple_js_ident(name)) {
            out.entry(alias.to_owned()).or_insert(ImportBinding {
                specifier: specifier.to_owned(),
                imported: ImportedName::Namespace,
            });
        }
        return;
    }
    if rest.starts_with('{') {
        let inside = rest.trim_start_matches('{').trim_end_matches('}');
        for entry in inside.split(',') {
            let entry = entry.trim();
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
            if is_simple_js_ident(imported) && is_simple_js_ident(bound) {
                out.entry(bound.to_owned()).or_insert(ImportBinding {
                    specifier: specifier.to_owned(),
                    imported: ImportedName::Named(imported.to_owned()),
                });
            }
        }
    }
}

pub(super) fn split_first_import_clause(clause: &str) -> (&str, &str) {
    let bytes = clause.as_bytes();
    let mut depth = 0i32;
    for (idx, byte) in bytes.iter().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b',' if depth == 0 => return (&clause[..idx], &clause[idx + 1..]),
            _ => {}
        }
    }
    (clause, "")
}

pub(super) fn collect_export_bindings(lex: &Lexed, analysis: &DeclAnalysis) -> ModuleExports {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut exports = ModuleExports::default();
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
                    let binding = classify_export_value(lex, value);
                    record_export_locals(&binding, &mut exports.exported_locals);
                    exports.default = Some(binding);
                } else if bytes.get(after) == Some(&b'{') {
                    if let Some(close) = find_matching_masked(masked, after, b'{', b'}') {
                        let reexport = export_clause_source(lex, close + 1);
                        let inside = &masked[after + 1..close];
                        for entry in inside.split(',') {
                            let entry = entry.trim();
                            if entry.is_empty() {
                                continue;
                            }
                            let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
                            let mut pieces = entry.split_whitespace();
                            let local = pieces.next().unwrap_or("");
                            let name = if pieces.next() == Some("as") {
                                pieces.next().unwrap_or(local)
                            } else {
                                local
                            };
                            if !is_simple_js_ident(name) || !is_simple_js_ident(local) {
                                continue;
                            }
                            let binding = match &reexport {
                                Some(specifier) => ExportBinding::ReExport {
                                    specifier: specifier.clone(),
                                    imported: ImportedName::Named(local.to_owned()),
                                },
                                None => {
                                    exports.exported_locals.insert(local.to_owned());
                                    ExportBinding::Local(local.to_owned())
                                }
                            };
                            exports.named.insert(name.to_owned(), binding);
                        }
                        i = close + 1;
                    }
                } else if bytes.get(after) == Some(&b'*') {
                    // `export * from './m'`: named imports through the star
                    // are not resolved and fail closed at the import site.
                } else if bytes.get(after) == Some(&b'=')
                    && bytes.get(after + 1) != Some(&b'=')
                    && bytes.get(after + 1) != Some(&b'>')
                {
                    let value = skip_ws(masked, after + 1);
                    let binding = classify_export_value(lex, value);
                    record_export_locals(&binding, &mut exports.exported_locals);
                    exports.default = Some(binding);
                } else if bytes
                    .get(after)
                    .is_some_and(|byte| is_js_ident_start(*byte))
                {
                    record_keyword_export(masked, bytes, after, &mut exports);
                }
            }
            "module" => {
                let after = skip_ws(masked, i);
                if bytes.get(after) == Some(&b'.') {
                    let prop = skip_ws(masked, after + 1);
                    if starts_with_keyword(masked, prop, "exports") {
                        record_module_export(lex, prop + "exports".len(), &mut exports);
                    }
                }
            }
            "exports" => record_module_export(lex, i, &mut exports),
            _ => {}
        }
    }
    for name in &analysis.exported_names {
        exports.exported_locals.insert(name.clone());
        exports
            .named
            .entry(name.clone())
            .or_insert_with(|| ExportBinding::Local(name.clone()));
    }
    exports
}

pub(super) fn export_clause_source(lex: &Lexed, from: usize) -> Option<String> {
    let masked = &lex.masked;
    let after = skip_ws(masked, from);
    if !starts_with_keyword(masked, after, "from") {
        return None;
    }
    let lit_pos = skip_ws(&lex.no_comments, after + "from".len());
    lex_string_at(lex, lit_pos).and_then(|literal| literal.value.clone())
}

pub(super) fn record_keyword_export(
    masked: &str,
    bytes: &[u8],
    after: usize,
    exports: &mut ModuleExports,
) {
    let mut p = after;
    if starts_with_keyword(masked, p, "async") {
        p = skip_ws(masked, p + "async".len());
    }
    let Some((word, word_end)) = parse_ident_at(masked, p) else {
        return;
    };
    if !matches!(
        word.as_str(),
        "const" | "let" | "var" | "function" | "class" | "interface" | "type" | "enum"
    ) {
        return;
    }
    let mut name_pos = skip_ws(masked, word_end);
    if bytes.get(name_pos) == Some(&b'*') {
        name_pos = skip_ws(masked, name_pos + 1);
    }
    if let Some((name, _)) = parse_ident_at(masked, name_pos) {
        exports.exported_locals.insert(name.clone());
        exports
            .named
            .insert(name.clone(), ExportBinding::Local(name));
    }
}

pub(super) fn record_module_export(lex: &Lexed, from: usize, exports: &mut ModuleExports) {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut pos = skip_ws(masked, from);
    let mut name: Option<String> = None;
    if bytes.get(pos) == Some(&b'.') {
        let Some((prop, end)) = parse_ident_at(masked, skip_ws(masked, pos + 1)) else {
            return;
        };
        name = Some(prop);
        pos = skip_ws(masked, end);
    } else if bytes.get(pos) == Some(&b'[') {
        let Some(close) = find_matching_masked(masked, pos, b'[', b']') else {
            return;
        };
        let lit_pos = skip_ws(&lex.no_comments, pos + 1);
        name = lex_string_at(lex, lit_pos).and_then(|literal| literal.value.clone());
        pos = skip_ws(masked, close + 1);
    }
    if bytes.get(pos) != Some(&b'=')
        || bytes.get(pos + 1) == Some(&b'=')
        || bytes.get(pos + 1) == Some(&b'>')
    {
        return;
    }
    let value = skip_ws(masked, pos + 1);
    let binding = classify_export_value(lex, value);
    record_export_locals(&binding, &mut exports.exported_locals);
    match name {
        Some(name) => {
            exports.named.insert(name, binding);
        }
        None => exports.default = Some(binding),
    }
}

pub(super) fn classify_export_value(lex: &Lexed, value: usize) -> ExportBinding {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    if value >= bytes.len() {
        return ExportBinding::Unresolved;
    }
    if bytes[value] == b'{' {
        let Some(close) = find_matching_masked(masked, value, b'{', b'}') else {
            return ExportBinding::Unresolved;
        };
        let mut locals = Vec::new();
        for (start, end) in split_top_level_masked(masked, value + 1, close) {
            let (start, end) = trim_range(masked, start, end);
            if start >= end {
                continue;
            }
            let entry = trim_whitespace_slice(masked, start, end);
            let entry = entry.strip_prefix("...").unwrap_or(entry).trim();
            if entry.is_empty() {
                continue;
            }
            let target = if let Some(colon) = top_level_colon(entry) {
                entry[colon + 1..].trim()
            } else {
                entry
            };
            if is_simple_js_ident(target) {
                locals.push(target.to_owned());
            }
        }
        return ExportBinding::Object(locals);
    }
    if let Some((name, end)) = parse_ident_at(masked, value) {
        let after = skip_ws(masked, end);
        if after == bytes.len() || matches!(bytes.get(after), Some(b';' | b'\n' | b'\r' | b',')) {
            return ExportBinding::Local(name);
        }
        return ExportBinding::Inline(value);
    }
    if starts_with_keyword(masked, value, "function") || starts_with_keyword(masked, value, "async")
    {
        let mut p = value;
        if starts_with_keyword(masked, p, "async") {
            p = skip_ws(masked, p + "async".len());
        }
        p = skip_ws(masked, p + "function".len());
        if bytes.get(p) == Some(&b'*') {
            p = skip_ws(masked, p + 1);
        }
        if let Some((name, _)) = parse_ident_at(masked, p) {
            return ExportBinding::Local(name);
        }
        return ExportBinding::Inline(value);
    }
    if bytes.get(value) == Some(&b'(') {
        return ExportBinding::Inline(value);
    }
    ExportBinding::Unresolved
}

pub(super) fn record_export_locals(binding: &ExportBinding, locals: &mut HashSet<String>) {
    match binding {
        ExportBinding::Local(name) => {
            locals.insert(name.clone());
        }
        ExportBinding::Object(values) => {
            locals.extend(values.iter().cloned());
        }
        ExportBinding::Inline(_) | ExportBinding::ReExport { .. } | ExportBinding::Unresolved => {}
    }
}
