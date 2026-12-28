//! Constant evaluation, f-strings, module index, and router/factory resolution.

use super::*;

// ---------------------------------------------------------------------------
// Constants and module resolution
// ---------------------------------------------------------------------------

/// String constants declared anywhere in the scanned tree, keyed by their last
/// dotted component.
#[derive(Default)]
pub(super) struct ConstIndex {
    pub(super) by_name: HashMap<String, BTreeSet<String>>,
}

impl ConstIndex {
    pub(super) fn collect(files: &[ParsedFile]) -> Self {
        let mut index = Self::default();
        for file in files {
            for (line_idx, line) in file.masked.iter().enumerate() {
                if !line.statement {
                    continue;
                }
                let text = &line.text;
                let trimmed = text.trim_start();
                if trimmed.starts_with('@')
                    || keyword_rest(trimmed, "def").is_some()
                    || keyword_rest(trimmed, "async").is_some()
                    || keyword_rest(trimmed, "class").is_some()
                    || keyword_rest(trimmed, "if").is_some()
                    || keyword_rest(trimmed, "return").is_some()
                {
                    continue;
                }
                let end = logical_statement_end(&file.masked, line_idx);
                let joined_masked = file.masked[line_idx..=end]
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let joined_orig = file.lines[line_idx..=end].join("\n");
                let clean_orig = strip_py_comments_preserve_len(&joined_orig);
                let Some(eq) = find_assignment_eq(&joined_masked, 0) else {
                    continue;
                };
                let left = joined_masked[..eq].trim();
                let name = left
                    .split(':')
                    .next()
                    .unwrap_or(left)
                    .trim()
                    .rsplit('.')
                    .next()
                    .unwrap_or("")
                    .trim();
                if !is_simple_py_identifier(name) {
                    continue;
                }
                let Some((value, _)) = element_static_value(clean_orig[eq + 1..].trim()) else {
                    continue;
                };
                index
                    .by_name
                    .entry(name.to_owned())
                    .or_default()
                    .insert(value);
            }
        }
        index
    }

    /// Resolve a prefix expression to a static string when it is a literal,
    /// `None`, a dotted name bound to exactly one literal in the tree, or an
    /// f-string whose interpolations all resolve that way.
    pub(super) fn resolve_prefix(&self, expr: &str) -> PrefixValue {
        let trimmed = expr.trim();
        if trimmed == "None" {
            return PrefixValue::Static(String::new());
        }
        if let Some(value) = static_string_expr(trimmed, self, &[]) {
            return PrefixValue::Static(value);
        }
        if let Some(value) = self.resolve_name(trimmed) {
            return PrefixValue::Static(value);
        }
        PrefixValue::Dynamic
    }

    /// Resolve one expression (a string literal, or a dotted name bound to
    /// exactly one literal in the tree) to its static string value.
    pub(super) fn resolve_name(&self, expr: &str) -> Option<String> {
        let trimmed = expr.trim();
        if trimmed == "None" {
            return Some(String::new());
        }
        if let Some((value, _)) = element_static_value(trimmed) {
            return Some(value);
        }
        if is_dotted_identifier(trimmed) {
            let last = last_dotted_component(trimmed);
            if let Some(values) = self.by_name.get(last)
                && values.len() == 1
            {
                return values.iter().next().cloned();
            }
        }
        None
    }
}

/// Statically evaluate a Python string expression: plain string literals,
/// f-strings whose interpolations resolve through `consts`, and implicit
/// concatenation of both.
///
/// `locals` names are runtime values (handler parameters) and never resolve to
/// a tree constant, even when a same-named constant exists elsewhere.
pub(super) fn static_string_expr(
    element: &str,
    consts: &ConstIndex,
    locals: &[&str],
) -> Option<String> {
    let literals = scan_py_literals(element);
    if literals.is_empty() {
        return None;
    }
    let mut value = String::new();
    let mut cursor = 0usize;
    for literal in &literals {
        if !is_ignorable_gap(&element[cursor..literal.start]) {
            return None;
        }
        match &literal.value {
            Some(text) => value.push_str(text),
            None => {
                let raw = &element[literal.start..literal.end];
                value.push_str(&evaluate_fstring(raw, consts, locals)?);
            }
        }
        cursor = literal.end;
    }
    if !is_ignorable_gap(&element[cursor..]) {
        return None;
    }
    Some(value)
}

/// Evaluate one f-string literal (`f"..."`, `rf'...'`, triple-quoted included)
/// when every interpolation is statically resolvable.
///
/// Doubled braces are unescaped (`{{id}}` -> `{id}`). A single-brace
/// interpolation must resolve through [`ConstIndex::resolve_name`] and must
/// not carry a conversion (`!r`) or format spec (`:...`); anything else keeps
/// the whole expression dynamic.
pub(super) fn evaluate_fstring(raw: &str, consts: &ConstIndex, locals: &[&str]) -> Option<String> {
    let quote_idx = raw.find(['\'', '"'])?;
    let prefix = raw[..quote_idx].to_ascii_lowercase();
    if !prefix.contains('f') {
        return None;
    }
    let quote = raw.as_bytes()[quote_idx];
    let triple = raw.as_bytes().get(quote_idx + 1) == Some(&quote)
        && raw.as_bytes().get(quote_idx + 2) == Some(&quote);
    let delim = if triple { 3 } else { 1 };
    let content_start = quote_idx + delim;
    let content_end = raw.len().checked_sub(delim)?;
    if content_end < content_start {
        return None;
    }
    let content = &raw[content_start..content_end];
    let bytes = content.as_bytes();
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' if bytes.get(i + 1) == Some(&b'{') => {
                out.push('{');
                i += 2;
            }
            b'}' if bytes.get(i + 1) == Some(&b'}') => {
                out.push('}');
                i += 2;
            }
            b'{' => {
                let close = fstring_expr_end(content, i + 1)?;
                let inner = content[i + 1..close].trim();
                if inner.is_empty()
                    || find_top_level_byte(inner, b':').is_some()
                    || find_top_level_byte(inner, b'!').is_some()
                {
                    return None;
                }
                let head = inner.split('.').next().unwrap_or(inner).trim();
                if locals.contains(&head) {
                    return None;
                }
                out.push_str(&consts.resolve_name(inner)?);
                i = close + 1;
            }
            b'}' => return None,
            _ => {
                let ch = content[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    Some(out)
}

/// Offset of the `}` closing the f-string interpolation whose expression starts
/// at `start`, honoring nested brackets and quoted strings.
pub(super) fn fstring_expr_end(content: &str, start: usize) -> Option<usize> {
    let bytes = content.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' => i = advance_py_string(content, i),
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
            }
            b')' | b']' => {
                depth = depth.checked_sub(1)?;
                i += 1;
            }
            b'}' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Re-evaluate decorator paths that were not plain literals once the
/// tree-wide constant index is available: `f"{API_PREFIX}/health"` resolves
/// when `API_PREFIX` is bound to exactly one static string.
pub(super) fn resolve_route_paths(parsed: &mut [ParsedFile], consts: &ConstIndex) {
    for file in parsed {
        // A name bound anywhere in the file (parameter, assignment, loop or
        // with target) may shadow a module constant, so it is never resolved
        // from the tree-wide index. Over-blocking only makes a path dynamic.
        let shadowed = shadowed_names(file);
        for decl in &mut file.routes {
            let mut locals: Vec<&str> = decl
                .handler
                .params
                .iter()
                .map(|param| param.name.as_str())
                .collect();
            locals.extend(shadowed.iter().map(String::as_str));
            let resolved = match &decl.route.path {
                PathArg::Dynamic { line, expr } => {
                    static_string_expr(expr, consts, &locals).map(|value| (value, *line))
                }
                _ => None,
            };
            if let Some((value, line)) = resolved {
                decl.route.path = PathArg::Static { value, line };
            }
        }
    }
}

/// Identifiers bound as locals anywhere in one file: `def` parameters and the
/// left-hand side of `=`, `:=`, `+=`-style, `for` and `with`/`except ... as`.
///
/// A conservative superset is fine: every extra name only makes a route path
/// stay dynamic instead of risking a wrong static path.
pub(super) fn shadowed_names(file: &ParsedFile) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    // Indents of the enclosing `def` bodies; a binding only shadows a
    // module constant when it is local to a function.
    let mut fn_indents: Vec<usize> = Vec::new();
    for line in &file.masked {
        let text = line.text.as_str();
        let indent = line.indent;
        let def = text.find("def ");
        if let Some(def) = def
            && line.statement
        {
            while fn_indents.last().is_some_and(|depth| *depth >= indent) {
                fn_indents.pop();
            }
            if let Some(open) = text[def..].find('(').map(|offset| def + offset)
                && let Some(close) = matching_py_paren(text, open)
            {
                for part in text[open + 1..close].split(',') {
                    let part = part.trim().trim_start_matches(['*', '/']);
                    if let Some(name) = leading_identifier(part) {
                        names.insert(name.to_owned());
                    }
                }
            }
            fn_indents.push(indent);
            continue;
        }
        if line.statement {
            while fn_indents.last().is_some_and(|depth| *depth >= indent) {
                fn_indents.pop();
            }
        }
        if !fn_indents.last().is_some_and(|depth| *depth < indent) {
            continue;
        }
        if let Some(for_pos) = text.find("for ")
            && let Some(in_pos) = text[for_pos..].find(" in ").map(|offset| for_pos + offset)
        {
            for part in text[for_pos + 4..in_pos].split(',') {
                if let Some(name) = leading_identifier(part.trim()) {
                    names.insert(name.to_owned());
                }
            }
        }
        let bytes = text.as_bytes();
        for (index, byte) in bytes.iter().enumerate() {
            if *byte != b'=' || bytes.get(index + 1) == Some(&b'=') {
                continue;
            }
            let mut start = index;
            while start > 0
                && (is_py_ident_byte(bytes[start - 1])
                    || matches!(
                        bytes[start - 1],
                        b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^' | b' ' | b'\t'
                    ))
            {
                start -= 1;
            }
            for part in text[start..index].split(',') {
                let part = part
                    .trim()
                    .trim_end_matches(['+', '-', '*', '/', '%', '&', '|', '^'])
                    .trim();
                let part = part.split(':').next().unwrap_or("").trim();
                if let Some(name) = leading_identifier(part) {
                    names.insert(name.to_owned());
                }
            }
        }
        if let Some(as_pos) = text.rfind(" as ")
            && let Some(name) = leading_identifier(text[as_pos + 4..].trim())
        {
            names.insert(name.to_owned());
        }
    }
    names
}

/// First identifier of `text`, if it starts with one.
pub(super) fn leading_identifier(text: &str) -> Option<&str> {
    let end = text
        .char_indices()
        .take_while(|(_, ch)| ch.is_alphanumeric() || *ch == '_')
        .map(|(index, ch)| index + ch.len_utf8())
        .last()?;
    let name = &text[..end];
    name.starts_with(|ch: char| ch.is_alphabetic() || ch == '_')
        .then_some(name)
}

pub(super) fn is_py_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Offset of the `)` closing the `(` at `open` on one line, if any.
pub(super) fn matching_py_paren(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    for (index, byte) in bytes.iter().enumerate().skip(open) {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// Repo-relative Python modules indexed by dotted module path.
pub(super) struct ModuleIndex {
    pub(super) by_module: HashMap<String, Vec<usize>>,
    /// Indices of `__init__.py` files (package modules).
    pub(super) packages: HashSet<usize>,
}

impl ModuleIndex {
    pub(super) fn new(files: &[ParsedFile]) -> Self {
        let mut by_module: HashMap<String, Vec<usize>> = HashMap::new();
        let mut packages = HashSet::new();
        for (idx, file) in files.iter().enumerate() {
            by_module.entry(file.module.clone()).or_default().push(idx);
            if file.is_package {
                packages.insert(idx);
            }
        }
        for entries in by_module.values_mut() {
            entries.sort_unstable();
        }
        Self {
            by_module,
            packages,
        }
    }

    /// Resolve a module name exactly, then by unique path suffix (a `src/`
    /// layout means the computed module has an extra leading component).
    ///
    /// When `foo.py` and `foo/__init__.py` share a module name, Python imports
    /// the package first, so the `__init__.py` wins; remaining ambiguity
    /// resolves to nothing rather than an arbitrary first file.
    pub(super) fn resolve(&self, module: &str) -> Option<usize> {
        if module.is_empty() {
            return None;
        }
        if let Some(entries) = self.by_module.get(module) {
            return self.disambiguate(entries);
        }
        let mut matches: Vec<usize> = Vec::new();
        for (candidate, entries) in &self.by_module {
            if candidate == module
                || candidate.ends_with(&format!(".{module}"))
                || module.ends_with(&format!(".{candidate}"))
            {
                matches.extend(entries.iter().copied());
            }
        }
        matches.sort_unstable();
        matches.dedup();
        self.disambiguate(&matches)
    }

    pub(super) fn disambiguate(&self, entries: &[usize]) -> Option<usize> {
        match entries {
            [] => None,
            [only] => Some(*only),
            many => {
                let mut packages = many
                    .iter()
                    .copied()
                    .filter(|idx| self.packages.contains(idx));
                match (packages.next(), packages.next()) {
                    (Some(package), None) => Some(package),
                    _ => None,
                }
            }
        }
    }
}

pub(super) fn resolve_relative_module(importer: &ParsedFile, level: usize, module: &str) -> String {
    if level == 0 {
        return module.to_owned();
    }
    let mut base: Vec<&str> = importer
        .module
        .split('.')
        .filter(|s| !s.is_empty())
        .collect();
    if !importer.is_package {
        base.pop();
    }
    for _ in 1..level {
        base.pop();
    }
    if !module.is_empty() {
        base.extend(module.split('.').filter(|s| !s.is_empty()));
    }
    base.join(".")
}

/// Resolve a router reference expression (`router`, `items.router`,
/// `app.api.router`) to a router declaration, following static imports.
pub(super) fn resolve_router_ref(
    files: &[ParsedFile],
    modules: &ModuleIndex,
    file_idx: usize,
    expr: &str,
) -> Option<(usize, usize)> {
    let mut visiting = HashSet::new();
    resolve_router_ref_guarded(files, modules, file_idx, expr, 0, &mut visiting)
}

/// Resolve a router reference, following static imports and re-exports.
///
/// A package that re-exports a router (`app/api/__init__.py` containing
/// `from app.api.routes.items import router`) resolves through the target
/// module's own import bindings: when the name is not declared there, the same
/// name is resolved in that file. Resolution is depth-bounded and cycle-safe.
pub(super) fn resolve_router_ref_guarded(
    files: &[ParsedFile],
    modules: &ModuleIndex,
    file_idx: usize,
    expr: &str,
    depth: usize,
    visiting: &mut HashSet<(usize, String)>,
) -> Option<(usize, usize)> {
    if depth > MAX_ROUTER_RESOLVE_DEPTH {
        return None;
    }
    let key = (file_idx, expr.to_owned());
    if !visiting.insert(key.clone()) {
        return None;
    }
    let result = resolve_router_ref_once(files, modules, file_idx, expr, depth, visiting);
    visiting.remove(&key);
    result
}

pub(super) fn find_router(files: &[ParsedFile], file: usize, name: &str) -> Option<(usize, usize)> {
    files[file]
        .routers
        .iter()
        .position(|router| router.name == name)
        .map(|index| (file, index))
}

pub(super) fn resolve_router_ref_once(
    files: &[ParsedFile],
    modules: &ModuleIndex,
    file_idx: usize,
    expr: &str,
    depth: usize,
    visiting: &mut HashSet<(usize, String)>,
) -> Option<(usize, usize)> {
    let segments: Vec<&str> = expr.split('.').filter(|s| !s.is_empty()).collect();
    let first = *segments.first()?;
    if segments.len() == 1
        && let Some(found) = find_router(files, file_idx, first)
    {
        return Some(found);
    }
    for (module, name) in symbol_candidates(files, file_idx, expr) {
        if name.is_empty() {
            continue;
        }
        let Some(file) = modules.resolve(&module) else {
            continue;
        };
        if let Some(found) = find_router(files, file, &name) {
            return Some(found);
        }
        if let Some(found) =
            resolve_router_ref_guarded(files, modules, file, &name, depth + 1, visiting)
        {
            return Some(found);
        }
    }
    // `app = create_app()`: the owner is not a router declaration or import,
    // but a factory whose returned router is the real object.
    if segments.len() == 1
        && let Some(Some(callee)) = files[file_idx].factory_bindings.get(first)
        && let Some(found) = resolve_factory_ref(files, modules, file_idx, callee, depth, visiting)
    {
        return Some(found);
    }
    None
}

/// `(module, symbol)` candidates for a dotted reference, following static
/// imports (`from app import create_app`, `import app.api as api`).
pub(super) fn symbol_candidates(
    files: &[ParsedFile],
    file_idx: usize,
    expr: &str,
) -> Vec<(String, String)> {
    let segments: Vec<&str> = expr.split('.').filter(|s| !s.is_empty()).collect();
    let Some(first) = segments.first().copied() else {
        return Vec::new();
    };
    let mut candidates: Vec<(String, String)> = Vec::new();
    for import in &files[file_idx].imports {
        match &import.kind {
            ImportKind::Module { module, alias } => {
                if let Some(alias) = alias {
                    if alias != first || segments.len() < 2 {
                        continue;
                    }
                    push_module_candidate(&mut candidates, module, &segments[1..]);
                } else {
                    let module_parts: Vec<&str> = module.split('.').collect();
                    if segments.len() <= module_parts.len()
                        || segments[..module_parts.len()] != module_parts
                    {
                        continue;
                    }
                    push_module_candidate(&mut candidates, module, &segments[module_parts.len()..]);
                }
            }
            ImportKind::From {
                module,
                level,
                names,
            } => {
                let base = resolve_relative_module(&files[file_idx], *level, module);
                for (name, alias) in names {
                    let bound = alias.as_deref().unwrap_or(name);
                    if bound != first {
                        continue;
                    }
                    if segments.len() == 1 {
                        candidates.push((base.clone(), name.clone()));
                    } else {
                        let sub = if base.is_empty() {
                            name.clone()
                        } else {
                            format!("{base}.{name}")
                        };
                        push_module_candidate(&mut candidates, &sub, &segments[1..]);
                    }
                }
            }
        }
    }
    candidates
}

/// Resolve a factory callee (`create_app`) to the router its function returns.
///
/// Every statically known return of the function is resolved; the factory is
/// only trusted when exactly one router results, so a factory with branches
/// returning different routers fails closed.
pub(super) fn resolve_factory_ref(
    files: &[ParsedFile],
    modules: &ModuleIndex,
    file_idx: usize,
    expr: &str,
    depth: usize,
    visiting: &mut HashSet<(usize, String)>,
) -> Option<(usize, usize)> {
    if depth > MAX_ROUTER_RESOLVE_DEPTH {
        return None;
    }
    let mut outcomes: Vec<(usize, usize)> = Vec::new();
    collect_factory_outcomes(
        files,
        modules,
        file_idx,
        expr,
        depth,
        visiting,
        &mut outcomes,
    );
    for (module, symbol) in symbol_candidates(files, file_idx, expr) {
        let Some(file) = modules.resolve(&module) else {
            continue;
        };
        collect_factory_outcomes(
            files,
            modules,
            file,
            &symbol,
            depth,
            visiting,
            &mut outcomes,
        );
    }
    outcomes.sort_unstable();
    outcomes.dedup();
    match outcomes.as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}

pub(super) fn collect_factory_outcomes(
    files: &[ParsedFile],
    modules: &ModuleIndex,
    file: usize,
    function: &str,
    depth: usize,
    visiting: &mut HashSet<(usize, String)>,
    outcomes: &mut Vec<(usize, usize)>,
) {
    let Some(returns) = files[file].function_returns.get(function) else {
        return;
    };
    for expr in returns {
        if let Some(found) =
            resolve_router_ref_guarded(files, modules, file, expr, depth + 1, visiting)
        {
            outcomes.push(found);
        }
    }
}

/// Push the `(module, router name)` candidate for a `rest` chain below a
/// module (`items.router` -> (`...items`, `router`)).
pub(super) fn push_module_candidate(
    candidates: &mut Vec<(String, String)>,
    module: &str,
    rest: &[&str],
) {
    let Some(router_name) = rest.last() else {
        return;
    };
    let target_module = if rest.len() == 1 {
        module.to_owned()
    } else {
        format!("{module}.{}", rest[..rest.len() - 1].join("."))
    };
    candidates.push((target_module, (*router_name).to_owned()));
}
