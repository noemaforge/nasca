use super::*;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

/// Standard `homeassistant.const` URL constants used when the constant
/// module itself is outside the scanned include scope.
pub(super) const PYTHON_FRAMEWORK_STRING_CONSTANTS: &[(&str, &str)] = &[
    ("URL_ROOT", "/"),
    ("URL_API", "/api/"),
    ("URL_API_STREAM", "/api/stream"),
    ("URL_API_CORE_STATE", "/api/core/state"),
    ("URL_API_CONFIG", "/api/config"),
    ("URL_API_STATES", "/api/states"),
    ("URL_API_STATES_ENTITY", "/api/states/{}"),
    ("URL_API_EVENTS", "/api/events"),
    ("URL_API_EVENTS_EVENT", "/api/events/{}"),
    ("URL_API_SERVICES", "/api/services"),
    ("URL_API_SERVICES_SERVICE", "/api/services/{}/{}"),
    ("URL_API_COMPONENTS", "/api/components"),
    ("URL_API_ERROR_LOG", "/api/error_log"),
    ("URL_API_LOG_OUT", "/api/log_out"),
    ("URL_API_TEMPLATE", "/api/template"),
];

/// Resolve a known Home Assistant string constant by bare name.
pub(crate) fn python_framework_string_constant(name: &str) -> Option<&'static str> {
    PYTHON_FRAMEWORK_STRING_CONSTANTS
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, value)| *value)
}

/// One import binding scanned from a Python module's top-level statements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PythonImportBinding {
    /// Module path for `from X import Y` (X), or the imported module path for
    /// `import X as Y` (`is_module = true`).
    pub(crate) module: String,
    /// Imported name for `from X import Y` (ignored for module imports).
    pub(crate) imported: String,
    pub(crate) alias: String,
    pub(crate) is_module: bool,
}

/// One top-level module binding event, recorded in source order.
#[derive(Clone, Debug)]
pub(crate) enum PythonTopLevelEvent {
    Import(PythonImportBinding),
    Assignment(String, String),
}

/// Top-level binding events (imports and assignments, in source order) of one
/// Python module.
#[derive(Clone, Debug, Default)]
pub(crate) struct PythonModuleScan {
    pub(crate) events: Vec<PythonTopLevelEvent>,
}

impl PythonModuleScan {
    /// Iterate the module's import bindings in source order.
    pub(crate) fn imports(&self) -> impl Iterator<Item = &PythonImportBinding> {
        self.events.iter().filter_map(|event| match event {
            PythonTopLevelEvent::Import(binding) => Some(binding),
            PythonTopLevelEvent::Assignment(..) => None,
        })
    }
}

/// Resolved static string constants of one Python module.
pub(crate) type PythonConstMap = HashMap<String, String>;

pub(super) fn py_trim_outer_parens(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim();
        if !trimmed.starts_with('(') {
            return trimmed;
        }
        if matching_paren(trimmed, 0, AnchorLanguage::Python) == Some(trimmed.len() - 1) {
            text = &trimmed[1..trimmed.len() - 1];
        } else {
            return trimmed;
        }
    }
}

pub(super) fn py_skip_string_at(text: &str, idx: usize) -> Option<usize> {
    if !text.is_char_boundary(idx) {
        return None;
    }
    skip_string_literal_at(text, idx, AnchorLanguage::Python)
}

pub(super) fn py_split_top_level_plus(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0isize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after.max(i + 1);
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'+' if depth == 0 => {
                parts.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&text[start..]);
    parts
}

pub(super) fn py_is_simple_identifier(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && text
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
}

pub(super) fn py_is_dotted_identifier(text: &str) -> bool {
    text.split('.').all(py_is_simple_identifier)
}

/// Remove `#` comments while preserving byte length and string contents.
pub(super) fn py_strip_comments_preserve_len(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        if source.is_char_boundary(i)
            && let Some(start) = python_string_start_at(source, i)
        {
            let (_, _, after) = scan_python_string_literal(source, start);
            let after = after.max(i + 1).min(source.len());
            out.push_str(&source[i..after]);
            i = after;
            continue;
        }
        let Some(ch) = source[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub(super) fn py_eval_adjacent_string_literals(
    text: &str,
    consts: &PythonConstMap,
    allow_fstrings: bool,
) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut saw = false;
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if !text.is_char_boundary(i) {
            return None;
        }
        let start = python_string_start_at(text, i)?;
        let (content_start, content_end, after) = scan_python_string_literal(text, start);
        if content_end >= bytes.len() {
            return None;
        }
        if start.is_f {
            if !allow_fstrings {
                return None;
            }
            out.push_str(&py_eval_fstring_const(
                &text[content_start..content_end],
                consts,
            )?);
        } else {
            out.push_str(&text[content_start..content_end]);
        }
        saw = true;
        i = after.max(i + 1);
    }
    saw.then_some(out)
}

/// Evaluate an expression made only of plain string literals (implicit
/// concatenation allowed, f-strings rejected).
pub(crate) fn eval_python_static_string_literal(expr: &str) -> Option<String> {
    let clean = py_strip_comments_preserve_len(expr);
    let trimmed = py_trim_outer_parens(clean.trim());
    if trimmed.is_empty() {
        return None;
    }
    py_eval_adjacent_string_literals(trimmed, &PythonConstMap::new(), false)
}

/// Evaluate a static Python constant expression: string literal(s), `+`
/// concatenation, simple f-strings, or dotted constant lookups.
pub(crate) fn eval_python_const_expr(expr: &str, consts: &PythonConstMap) -> Option<String> {
    let clean = py_strip_comments_preserve_len(expr);
    let trimmed = py_trim_outer_parens(clean.trim());
    if trimmed.is_empty() {
        return None;
    }
    if let Some(value) = py_eval_adjacent_string_literals(trimmed, consts, true) {
        return Some(value);
    }
    let parts = py_split_top_level_plus(trimmed);
    if parts.len() > 1 {
        let mut out = String::new();
        for part in parts {
            out.push_str(&eval_python_const_expr(part, consts)?);
        }
        return Some(out);
    }
    if py_is_dotted_identifier(trimmed) {
        return consts.get(trimmed).cloned();
    }
    None
}

pub(super) fn py_eval_fstring_const(body: &str, consts: &PythonConstMap) -> Option<String> {
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut field = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    if next == '}' {
                        closed = true;
                        break;
                    }
                    field.push(next);
                }
                if !closed {
                    return None;
                }
                out.push_str(&eval_python_const_expr(&field, consts)?);
            }
            _ => out.push(ch),
        }
    }
    Some(out)
}

pub(crate) fn python_module_name(rel: &str) -> String {
    let mut_path = rel.strip_suffix(".py").unwrap_or(rel);
    let stripped = mut_path.strip_suffix("/__init__").unwrap_or(mut_path);
    let stripped = if stripped == "__init__" { "" } else { stripped };
    stripped.replace('/', ".")
}

pub(super) fn python_current_package(rel: &str) -> String {
    let module = python_module_name(rel);
    if rel.ends_with("__init__.py") {
        module
    } else if let Some(pos) = module.rfind('.') {
        module[..pos].to_owned()
    } else {
        String::new()
    }
}

pub(super) fn resolve_python_import_module(rel: &str, module_part: &str) -> String {
    let module_part = module_part.trim();
    let dots = module_part.chars().take_while(|ch| *ch == '.').count();
    let rest = &module_part[dots..];
    if dots == 0 {
        return rest.to_owned();
    }
    let mut package = python_current_package(rel);
    for _ in 1..dots {
        if let Some(pos) = package.rfind('.') {
            package.truncate(pos);
        } else {
            package.clear();
        }
    }
    if rest.is_empty() {
        package
    } else if package.is_empty() {
        rest.to_owned()
    } else {
        format!("{package}.{rest}")
    }
}

/// End byte offset of the logical Python statement starting at `start`.
/// Parenthesized multiline expressions and backslash continuations are
/// included; comments are ignored.
pub(super) fn python_logical_statement_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = start.min(bytes.len());
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after.max(i + 1);
            continue;
        }
        match bytes[i] {
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                if i >= bytes.len() {
                    return bytes.len();
                }
                if depth <= 0 {
                    return i;
                }
                i += 1;
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'\n' if depth <= 0 => {
                let mut k = i;
                if k > 0 && bytes[k - 1] == b'\r' {
                    k -= 1;
                }
                if k == 0 || bytes[k - 1] != b'\\' {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

pub(super) fn py_find_top_level_colon(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after.max(i + 1);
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

/// Scan a Python module's top-level assignments and imports. Multiline
/// logical statements (parenthesized or backslash-continued) are supported.
pub(crate) fn scan_python_module(rel: &str, source: &str) -> PythonModuleScan {
    let clean = py_strip_comments_preserve_len(source);
    let lines = line_ranges(&clean);
    let mut events = Vec::new();
    let mut line_idx = 0usize;
    while line_idx < lines.len() {
        let (start, end) = lines[line_idx];
        let line = &clean[start..end];
        let trimmed_line = line.trim_start();
        if trimmed_line.is_empty() || line.len() != trimmed_line.len() {
            line_idx += 1;
            continue;
        }
        let stmt_end = python_logical_statement_end(&clean, start);
        let stmt = clean[start..stmt_end].trim();
        let mut next = line_idx + 1;
        while next < lines.len() && lines[next].0 < stmt_end {
            next += 1;
        }
        let mut handled = false;
        if let Some(rest) = stmt.strip_prefix("from ") {
            if let Some(import_pos) = rest.find(" import ") {
                let module_part = rest[..import_pos].trim();
                let module = resolve_python_import_module(rel, module_part);
                let mut names = rest[import_pos + " import ".len()..].trim();
                if let Some(inner) = names.strip_prefix('(') {
                    names = inner.strip_suffix(')').unwrap_or(inner).trim();
                }
                for part in names.split(',') {
                    let part = part.trim();
                    if part.is_empty() || part == "*" {
                        continue;
                    }
                    let mut tokens = part.split_whitespace();
                    let Some(imported) = tokens.next() else {
                        continue;
                    };
                    let alias = match (tokens.next(), tokens.next()) {
                        (Some("as"), Some(alias)) => alias,
                        _ => imported,
                    };
                    events.push(PythonTopLevelEvent::Import(PythonImportBinding {
                        module: module.clone(),
                        imported: imported.to_owned(),
                        alias: alias.to_owned(),
                        is_module: false,
                    }));
                }
            }
            handled = true;
        } else if let Some(rest) = stmt.strip_prefix("import ") {
            for part in rest.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let mut tokens = part.split_whitespace();
                let Some(module) = tokens.next() else {
                    continue;
                };
                // `import pkg.consts` binds the dotted name `pkg.consts` (not
                // just `pkg`), so unaliased dotted imports keep their full
                // module path as the lookup prefix.
                let alias = match (tokens.next(), tokens.next()) {
                    (Some("as"), Some(alias)) => alias,
                    _ => module,
                };
                events.push(PythonTopLevelEvent::Import(PythonImportBinding {
                    module: module.to_owned(),
                    imported: String::new(),
                    alias: alias.to_owned(),
                    is_module: true,
                }));
            }
            handled = true;
        } else if stmt.starts_with("def ")
            || stmt.starts_with("async ")
            || stmt.starts_with("class ")
            || stmt.starts_with('@')
        {
            handled = true;
        }
        if !handled && let Some(eq) = find_top_level_assign_eq(stmt) {
            let left_raw = stmt[..eq].trim();
            let left = match py_find_top_level_colon(left_raw) {
                Some(colon) => left_raw[..colon].trim(),
                None => left_raw,
            };
            if py_is_simple_identifier(left) {
                let expr = stmt[eq + 1..].trim();
                if !expr.is_empty() {
                    events.push(PythonTopLevelEvent::Assignment(
                        left.to_owned(),
                        expr.to_owned(),
                    ));
                }
            }
        }
        line_idx = next.max(line_idx + 1);
    }
    PythonModuleScan { events }
}

pub(super) fn python_scan_defines(scan: &PythonModuleScan, name: &str) -> bool {
    scan.events.iter().any(|event| match event {
        PythonTopLevelEvent::Assignment(candidate, _) => candidate == name,
        PythonTopLevelEvent::Import(binding) => binding.alias == name,
    })
}

/// Apply one import binding to `map` from the previous pass's `snapshot`
/// resolution.
///
/// `import X` / `import X as Y` (`is_module`) re-exports every constant of X
/// under `Y.<name>`; `from X import Y` binds X's `Y` constant, with the
/// built-in `homeassistant.const` table substituted only for names the module
/// itself does not define (mirrored for module imports).
pub(super) fn apply_python_import_binding(
    binding: &PythonImportBinding,
    snapshot: &HashMap<String, PythonConstMap>,
    module_scans: &HashMap<String, PythonModuleScan>,
    map: &mut PythonConstMap,
) {
    if binding.is_module {
        if let Some(target) = snapshot.get(&binding.module) {
            for (key, value) in target {
                map.insert(format!("{}.{}", binding.alias, key), value.clone());
            }
        }
        if binding.module == "homeassistant.const" {
            for (name, value) in PYTHON_FRAMEWORK_STRING_CONSTANTS {
                if !python_const_module_defines(module_scans, name) {
                    map.insert(format!("{}.{}", binding.alias, name), (*value).to_owned());
                }
            }
        }
        return;
    }
    if binding.module == "homeassistant.const" {
        let defined = module_scans
            .get("homeassistant.const")
            .is_some_and(|scan| python_scan_defines(scan, &binding.imported));
        if !defined && let Some(value) = python_framework_string_constant(&binding.imported) {
            map.insert(binding.alias.clone(), value.to_owned());
        }
    }
    if let Some(target) = snapshot.get(&binding.module)
        && let Some(value) = target.get(&binding.imported)
    {
        map.insert(binding.alias.clone(), value.clone());
    }
    let submodule = format!("{}.{}", binding.module, binding.imported);
    if let Some(target) = snapshot.get(&submodule) {
        for (key, value) in target {
            map.insert(format!("{}.{}", binding.alias, key), value.clone());
        }
    }
}

/// Whether the scanned `homeassistant.const` module (repo-local or absent)
/// defines `name` itself; the built-in table only fills the gaps.
pub(super) fn python_const_module_defines(
    module_scans: &HashMap<String, PythonModuleScan>,
    name: &str,
) -> bool {
    module_scans
        .get("homeassistant.const")
        .is_some_and(|scan| python_scan_defines(scan, name))
}

/// Fixed-point resolution of every scanned module's static string constants.
///
/// Python executes top-level statements in source order, so each pass applies
/// one module's import and assignment events sequentially: an assignment later
/// in the file overrides an earlier import binding (and vice versa), and the
/// last foldable assignment wins. Import events read the previous pass's
/// snapshot, keeping cycles convergent.
pub(super) fn resolve_python_const_maps(
    module_scans: &HashMap<String, PythonModuleScan>,
) -> HashMap<String, PythonConstMap> {
    let mut resolved: HashMap<String, PythonConstMap> = module_scans
        .keys()
        .map(|module| (module.clone(), PythonConstMap::new()))
        .collect();
    let mut modules: Vec<String> = module_scans.keys().cloned().collect();
    modules.sort();
    for _ in 0..16 {
        let snapshot = resolved.clone();
        let mut next: HashMap<String, PythonConstMap> = HashMap::with_capacity(module_scans.len());
        let mut changed = false;
        for module in &modules {
            let scan = &module_scans[module];
            let mut map = PythonConstMap::new();
            for event in &scan.events {
                match event {
                    PythonTopLevelEvent::Import(binding) => {
                        apply_python_import_binding(binding, &snapshot, module_scans, &mut map);
                    }
                    PythonTopLevelEvent::Assignment(name, expr) => {
                        // A non-foldable assignment removes any earlier static
                        // value for that name (Python's last binding is what
                        // the class body would observe).
                        match eval_python_const_expr(expr, &map) {
                            Some(value) => {
                                map.insert(name.clone(), value);
                            }
                            None => {
                                map.remove(name);
                            }
                        }
                    }
                }
            }
            if snapshot.get(module) != Some(&map) {
                changed = true;
            }
            next.insert(module.clone(), map);
        }
        resolved = next;
        if !changed {
            break;
        }
    }
    resolved
}

/// Resolve module-level Python string constants for the given source files,
/// following imports across files in the set.
#[cfg(test)]
pub(crate) fn build_python_const_maps(sources: &[(String, String)]) -> Vec<PythonConstMap> {
    let module_names: Vec<String> = sources
        .iter()
        .map(|(rel, _)| python_module_name(rel))
        .collect();
    let mut module_scans: HashMap<String, PythonModuleScan> = HashMap::new();
    for ((rel, source), module) in sources.iter().zip(module_names.iter()) {
        if !module_scans.contains_key(module) {
            module_scans.insert(module.clone(), scan_python_module(rel, source));
        }
    }
    let resolved = resolve_python_const_maps(&module_scans);
    module_names
        .iter()
        .map(|module| resolved.get(module).cloned().unwrap_or_default())
        .collect()
}

pub(super) fn load_repo_python_module(repo_root: &Path, module: &str) -> Option<(String, String)> {
    let segments: Vec<&str> = module.split('.').collect();
    if segments.is_empty() || segments.iter().any(|part| !py_is_simple_identifier(part)) {
        return None;
    }
    let base = segments.join("/");
    for rel in [format!("{base}.py"), format!("{base}/__init__.py")] {
        let full = repo_root.join(&rel);
        let Ok(canonical) = fs::canonicalize(&full) else {
            continue;
        };
        if !canonical.starts_with(repo_root) || !canonical.is_file() {
            continue;
        }
        let Ok(source) = fs::read_to_string(&canonical) else {
            continue;
        };
        return Some((rel, source));
    }
    None
}

/// Resolve module-level Python string constants for the given source files,
/// following repo-local imports (bounded) so the adapter and the citation
/// reader fold the same values even when imported modules sit outside the
/// discovery include scope (e.g. a repo-local `homeassistant/const.py`).
///
/// All given sources are scanned; imported modules not among them are loaded
/// from `repo_root` transitively, bounded to 128 extra modules. Returns one
/// map per input source, in input order.
pub(crate) fn resolve_python_const_maps_for_repo(
    repo_root: &Path,
    sources: &[(String, String)],
) -> Vec<PythonConstMap> {
    let canonical_root = fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
    let mut scans: HashMap<String, PythonModuleScan> = HashMap::new();
    let mut queue: Vec<String> = Vec::new();
    let mut queued_modules: HashSet<String> = HashSet::new();
    pub(super) fn queue_binding(
        binding: &PythonImportBinding,
        queue: &mut Vec<String>,
        queued: &mut HashSet<String>,
    ) {
        let mut candidates = vec![binding.module.clone()];
        if !binding.is_module {
            candidates.push(format!("{}.{}", binding.module, binding.imported));
        }
        for candidate in candidates {
            if candidate.is_empty() {
                continue;
            }
            if queued.insert(candidate.clone()) {
                queue.push(candidate);
            }
        }
    }
    for (rel, source) in sources {
        let module = python_module_name(rel);
        if scans.contains_key(&module) {
            continue;
        }
        let scan = scan_python_module(rel, source);
        for binding in scan.imports() {
            queue_binding(binding, &mut queue, &mut queued_modules);
        }
        scans.insert(module, scan);
    }
    let mut loaded = 0usize;
    while let Some(candidate) = queue.pop() {
        if loaded >= 128 || candidate.is_empty() || scans.contains_key(&candidate) {
            continue;
        }
        let Some((rel, source)) = load_repo_python_module(&canonical_root, &candidate) else {
            continue;
        };
        let module = python_module_name(&rel);
        if scans.contains_key(&module) {
            continue;
        }
        loaded += 1;
        let scan = scan_python_module(&rel, &source);
        for binding in scan.imports() {
            queue_binding(binding, &mut queue, &mut queued_modules);
        }
        scans.insert(module, scan);
    }
    let resolved = resolve_python_const_maps(&scans);
    sources
        .iter()
        .map(|(rel, _)| {
            resolved
                .get(&python_module_name(rel))
                .cloned()
                .unwrap_or_default()
        })
        .collect()
}

/// Resolve module-level Python constants for a cited file inside the repo,
/// following repo-local imports (bounded) so the reader and adapter fold the
/// same values.
pub(crate) fn resolve_python_consts_for_repo(
    repo_root: &Path,
    cited_rel: &str,
    cited_source: &str,
) -> PythonConstMap {
    resolve_python_const_maps_for_repo(
        repo_root,
        &[(cited_rel.to_owned(), cited_source.to_owned())],
    )
    .into_iter()
    .next()
    .unwrap_or_default()
}
