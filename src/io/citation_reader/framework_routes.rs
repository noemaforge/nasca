use super::*;
use std::collections::BTreeSet;
use std::path::Path;

use crate::core::lexical::Family;
use crate::core::path_template::normalize_path_template;
use crate::core::route_anchor::{self, LiteralSpan};

const MAX_DJANGO_VIEW_FILES: usize = 16;
const MAX_DJANGO_VIEW_BYTES: usize = 512 * 1024;

/// Normalize trailing slashes for comparison (`"/nodes/"` and `"/nodes"` match;
/// `"/"` stays `"/"`).
fn trim_trailing_slash_route(path: &str) -> &str {
    if path == "/" {
        "/"
    } else {
        path.trim_end_matches('/')
    }
}

/// Reject `path(`/`re_path(` calls that are member calls (`router.path(...)`,
/// `self.path(...)`) or function definitions (`def path(...)`).
fn is_bare_django_path_call(text: &str, idx: usize) -> bool {
    let before = text[..idx].trim_end();
    if before.ends_with('.') {
        return false;
    }
    if before.ends_with("def")
        && before[..before.len() - 3]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
    {
        return false;
    }
    true
}

/// Whether a comment-stripped Gleam span contains a segment-list pattern arm
/// matching `method` and `path` (e.g. `Get, ["nodes"] ->`,
/// `http.Get, ["nodes", id] ->`, or `["nodes"], Post ->`).
pub(super) fn gleam_segment_route_matches(text: &str, method: &str, path: &str) -> bool {
    let Some(method_id) = route_anchor::method_id(method) else {
        return false;
    };
    let normalized = normalize_path_template(path).path;
    let trimmed = normalized.trim_start_matches('/').trim_end_matches('/');
    let mut segment_names: Vec<&str> = Vec::new();
    let mut segments: Vec<Option<u64>> = Vec::new();
    if !trimmed.is_empty() {
        for raw_seg in trimmed.split('/') {
            if raw_seg.is_empty() {
                continue;
            }
            if (raw_seg.starts_with('{') && raw_seg.ends_with('}')) || raw_seg.starts_with(':') {
                segments.push(None);
            } else {
                let id = match segment_names.iter().position(|known| *known == raw_seg) {
                    Some(idx) => (idx as u64) + 1,
                    None => {
                        segment_names.push(raw_seg);
                        segment_names.len() as u64
                    }
                };
                segments.push(Some(id));
            }
        }
    }
    let language = AnchorLanguage::Other(Family::Gleam);
    let literals: Vec<LiteralSpan> = find_string_spans(text, language)
        .iter()
        .map(|span| literal_span(text, *span))
        .collect();
    let tokens = route_anchor::tokenize_segments(text, &literals, &segment_names);
    route_anchor::segment_anchor_matches(method_id, &segments, &tokens)
}

/// Whether a comment-stripped Python span contains a Django `path(...)` or
/// `re_path(...)` call whose view argument wraps `method` inline
/// (`require_GET(view)`, `require_POST(view)`, `require_safe(view)`, or
/// `require_http_methods([...])(view)`).
pub(super) fn django_inline_route_matches(text: &str, method: &str, path: &str) -> bool {
    let Some(method_id) = route_anchor::method_id(method) else {
        return false;
    };
    let normalized_target = normalize_path_template(path).path;
    let literals: Vec<LiteralSpan> = find_string_spans(text, AnchorLanguage::Python)
        .iter()
        .map(|span| literal_span(text, *span))
        .collect();
    for call_name in ["path", "re_path"] {
        let mut search = 0;
        while let Some(rel) = text[search..].find(call_name) {
            let idx = search + rel;
            let end = idx + call_name.len();
            if left_ident_boundary(text, idx)
                && right_ident_boundary(text, end)
                && is_bare_django_path_call(text, idx)
                && !literals.iter().any(|lit| lit.start <= idx && idx < lit.end)
            {
                let after_ws = text[end..].trim_start();
                if after_ws.starts_with('(') {
                    let open = text.len() - after_ws.len();
                    if let Some(close) = matching_paren(text, open, AnchorLanguage::Python) {
                        let slice = &text[idx..=close];
                        let slice_lits: Vec<LiteralSpan> =
                            find_string_spans(slice, AnchorLanguage::Python)
                                .iter()
                                .map(|span| literal_span(slice, *span))
                                .collect();
                        let tokens = route_anchor::tokenize_django_inline(
                            slice,
                            &slice_lits,
                            &normalized_target,
                            method_id,
                        );
                        if route_anchor::django_inline_matches(method_id, 1, &tokens) {
                            return true;
                        }
                        // Never inspect nested `path(...)` / `re_path(...)` calls
                        // inside an outer `path(...)` / `re_path(...)` call.
                        search = close + 1;
                        continue;
                    }
                }
            }
            search = next_char_boundary(text, idx);
            if search >= text.len() {
                break;
            }
        }
    }
    false
}

/// Compute the brace/paren nesting depth at the start of 1-based `start_line`
/// across the comment-stripped full JS/TS file. Fails closed (`false` / `> 0`)
/// when the cited span sits inside a block, namespace, or function body.
fn js_entering_depth(cached: &super::reader::CachedSource, start_line: u32) -> usize {
    if start_line <= 1 {
        return 0;
    }
    let prefix = cached.anchor_text(1, start_line - 1);
    let literals: Vec<LiteralSpan> = find_string_spans(&prefix, AnchorLanguage::JavaScript)
        .iter()
        .map(|span| literal_span(&prefix, *span))
        .collect();
    let tokens = route_anchor::tokenize_js_exports(&prefix, &literals);
    let mut depth = 0usize;
    for token in tokens {
        match token {
            route_anchor::ExportToken::Opener | route_anchor::ExportToken::BraceOpen => {
                depth += 1;
            }
            route_anchor::ExportToken::Closer | route_anchor::ExportToken::BraceClose => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    depth
}

/// Mask comments AND multiline Python strings (`"""..."""`, `'''...'''`,
/// backslash-continued strings) across an entire Python file before scanning
/// imports, decorators, or class blocks.
fn masked_python_file(cached: &super::reader::CachedSource) -> String {
    let raw = String::from_utf8_lossy(&cached.content);
    let stripped = cached.full_anchor_text();
    comments::mask_multiline_python_strings(&stripped, &raw, comments::PythonStringState::Code)
}

impl CitationReader {
    /// Repo-aware Next.js App Router fallback: accepts a citation into
    /// `(src/)?app/.../route.{ts,tsx,js,jsx,mjs,mts}` when the route path
    /// derived from the file path matches `path`, the span begins at top level
    /// (depth 0 in the file), and the span exports a top-level uppercase
    /// handler for `method`.
    pub(super) fn nextjs_operation_anchor_fallback(
        &self,
        citation: &Citation,
        method: &str,
        path: &str,
    ) -> bool {
        let Some(file_route) = route_anchor::nextjs_route_path_from_file(&citation.file) else {
            return false;
        };
        let target_route = normalize_path_template(path).path;
        if trim_trailing_slash_route(&file_route) != trim_trailing_slash_route(&target_route) {
            return false;
        }
        let Some(method_id) = route_anchor::method_id(method) else {
            return false;
        };
        let Ok(cached) = self.load_source(&citation.file) else {
            return false;
        };
        if js_entering_depth(&cached, citation.start_line) != 0 {
            return false;
        }
        let span_text = cached.anchor_text(citation.start_line, citation.end_line);
        let literals: Vec<LiteralSpan> = find_string_spans(&span_text, AnchorLanguage::JavaScript)
            .iter()
            .map(|span| literal_span(&span_text, *span))
            .collect();
        let tokens = route_anchor::tokenize_js_exports(&span_text, &literals);
        route_anchor::nextjs_export_matches(method_id, &tokens)
    }

    /// Repo-aware Django `urls.py` -> `views.py` fallback: when the cited span
    /// contains a bare `path(...)` or `re_path(...)` entry whose route
    /// normalizes to `path`, resolves the referenced view symbol strictly
    /// inside `repo_root` and verifies that the view explicitly declares
    /// `method` via a Django/DRF decorator (top-level FBV) or direct class-body
    /// handler method (CBV `.as_view()`).
    pub(super) fn django_operation_anchor_fallback(
        &self,
        citation: &Citation,
        method: &str,
        path: &str,
    ) -> bool {
        if !citation.file.ends_with(".py") {
            return false;
        }
        let Ok(cached) = self.load_source(&citation.file) else {
            return false;
        };
        let span_text = cached.anchor_text(citation.start_line, citation.end_line);
        let target_route = normalize_path_template(path).path;
        let entries = django_url_entries(&span_text, &target_route);
        if entries.is_empty() {
            return false;
        }
        let masked_full = masked_python_file(&cached);
        let imports = parse_python_imports(&masked_full);
        let mut visited = BTreeSet::new();
        visited.insert(citation.file.replace('\\', "/"));
        let mut files_read = 1usize;
        let mut bytes_read = cached.content.len();

        for view_ref in entries {
            // Respect explicit `.as_view(http_method_names=[...])` restrictions.
            if let Some(allowed) = &view_ref.allowed_methods
                && !allowed.iter().any(|m| m.eq_ignore_ascii_case(method))
            {
                continue;
            }
            let candidates = resolve_django_view_candidates(&citation.file, &view_ref, &imports);
            for candidate in candidates {
                match candidate {
                    ViewCandidate::Local { symbol, is_cbv } => {
                        if django_file_declares_method(&masked_full, &symbol, is_cbv, method) {
                            return true;
                        }
                    }
                    ViewCandidate::Module {
                        rel_paths,
                        symbol,
                        is_cbv,
                    } => {
                        for rel in rel_paths {
                            let norm = rel.replace('\\', "/");
                            if visited.contains(&norm) {
                                if let Ok(mod_cached) = self.load_source(&norm) {
                                    let mod_masked = masked_python_file(&mod_cached);
                                    if django_file_declares_method(
                                        &mod_masked,
                                        &symbol,
                                        is_cbv,
                                        method,
                                    ) {
                                        return true;
                                    }
                                }
                                continue;
                            }
                            if files_read >= MAX_DJANGO_VIEW_FILES {
                                continue;
                            }
                            let Ok(mod_cached) = self.load_source(&norm) else {
                                continue;
                            };
                            let size = mod_cached.content.len();
                            if bytes_read.saturating_add(size) > MAX_DJANGO_VIEW_BYTES {
                                continue;
                            }
                            visited.insert(norm);
                            files_read += 1;
                            bytes_read += size;
                            let mod_masked = masked_python_file(&mod_cached);
                            if django_file_declares_method(&mod_masked, &symbol, is_cbv, method) {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        false
    }
}

#[derive(Debug)]
struct DjangoViewRef {
    segments: Vec<String>,
    is_cbv: bool,
    /// When `.as_view(http_method_names=[...])` restricts methods, stores the
    /// allowed names; `None` means no restriction was specified.
    allowed_methods: Option<Vec<String>>,
}

#[derive(Debug)]
enum ViewCandidate {
    Local {
        symbol: String,
        is_cbv: bool,
    },
    Module {
        rel_paths: Vec<String>,
        symbol: String,
        is_cbv: bool,
    },
}

#[derive(Debug)]
enum PythonImport {
    From {
        dots: usize,
        module: String,
        name: String,
        alias: String,
    },
    Direct {
        module: String,
        alias: String,
    },
}

fn django_url_entries(span_text: &str, target_route: &str) -> Vec<DjangoViewRef> {
    let mut entries = Vec::new();
    let spans = find_string_spans(span_text, AnchorLanguage::Python);
    for call_name in ["path", "re_path"] {
        let mut search = 0;
        while let Some(rel) = span_text[search..].find(call_name) {
            let idx = search + rel;
            let end = idx + call_name.len();
            if left_ident_boundary(span_text, idx)
                && right_ident_boundary(span_text, end)
                && is_bare_django_path_call(span_text, idx)
                && !occurrence_in_string(&spans, idx, end)
            {
                let after_ws = span_text[end..].trim_start();
                if after_ws.starts_with('(') {
                    let open = span_text.len() - after_ws.len();
                    if let Some(close) = matching_paren(span_text, open, AnchorLanguage::Python) {
                        let args = split_top_level_args(&span_text[open + 1..close]);
                        if let Some(view_ref) = extract_django_view_ref(&args, target_route) {
                            entries.push(view_ref);
                        }
                    }
                }
            }
            search = next_char_boundary(span_text, idx);
            if search >= span_text.len() {
                break;
            }
        }
    }
    entries
}

fn split_top_level_args(body: &str) -> Vec<&str> {
    let mut args = Vec::new();
    let bytes = body.as_bytes();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_string_literal_at(body, i, AnchorLanguage::Python) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                let slice = body[start..i].trim();
                if !slice.is_empty() {
                    args.push(slice);
                }
                start = i + 1;
            }
            _ => {}
        }
        i = next_char_boundary(body, i);
    }
    let tail = body[start..].trim();
    if !tail.is_empty() {
        args.push(tail);
    }
    args
}

fn extract_django_view_ref(args: &[&str], target_route: &str) -> Option<DjangoViewRef> {
    if args.len() < 2 {
        return None;
    }
    let route_arg = args[0]
        .strip_prefix("route")
        .and_then(|s| s.trim_start().strip_prefix('='))
        .map_or(args[0], str::trim);
    let (route_lit, after) = string_literal_at(route_arg, 0, AnchorLanguage::Python)?;
    if !route_arg[after..].trim().is_empty() {
        return None;
    }
    let norm = route_anchor::normalize_django_path(route_lit);
    if trim_trailing_slash_route(&norm) != trim_trailing_slash_route(target_route) {
        return None;
    }
    let view_arg = args[1]
        .strip_prefix("view")
        .and_then(|s| s.trim_start().strip_prefix('='))
        .map_or(args[1], str::trim);
    parse_view_expr(view_arg)
}

fn parse_view_expr(expr: &str) -> Option<DjangoViewRef> {
    let trimmed = expr.trim();
    let (base, is_cbv, allowed_methods) = if let Some(prefix) = trimmed.strip_suffix(')') {
        let (callee, as_view_args) = prefix.rsplit_once(".as_view(")?;
        let allowed = parse_as_view_allowed_methods(as_view_args)?;
        (callee.trim(), true, allowed)
    } else {
        (trimmed, false, None)
    };
    let segments: Vec<String> = base
        .split('.')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if segments.is_empty()
        || !segments
            .iter()
            .all(|seg| seg.chars().all(|c| c.is_alphanumeric() || c == '_'))
    {
        return None;
    }
    Some(DjangoViewRef {
        segments,
        is_cbv,
        allowed_methods,
    })
}

/// Inspect `.as_view(...)` arguments for `http_method_names=[...]`.
/// Returns `Some(None)` when no restriction is passed, `Some(Some(list))` when
/// restricted to a static literal list/tuple, and `None` (fail closed) if
/// `http_method_names` is dynamic/unparseable.
fn parse_as_view_allowed_methods(as_view_args: &str) -> Option<Option<Vec<String>>> {
    for arg in split_top_level_args(as_view_args) {
        if let Some(after_kw) = arg
            .strip_prefix("http_method_names")
            .and_then(|s| s.trim_start().strip_prefix('='))
        {
            let expr = after_kw.trim();
            let body = expr
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .or_else(|| expr.strip_prefix('(').and_then(|s| s.strip_suffix(')')))?;
            let mut methods = Vec::new();
            for item in split_top_level_args(body) {
                let (lit, after) = string_literal_at(item, 0, AnchorLanguage::Python)?;
                if !item[after..].trim().is_empty() {
                    return None;
                }
                methods.push(lit.to_owned());
            }
            return Some(Some(methods));
        }
    }
    Some(None)
}

fn parse_python_imports(text: &str) -> Vec<PythonImport> {
    let mut imports = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut idx = 0usize;
    while idx < lines.len() {
        let trimmed = lines[idx].trim();
        idx += 1;
        if let Some(rest) = trimmed.strip_prefix("from ") {
            let Some((lhs, rhs_start)) = rest.split_once(" import ") else {
                continue;
            };
            let lhs = lhs.trim();
            let dots = lhs.chars().take_while(|c| *c == '.').count();
            let module = lhs[dots..].trim().to_owned();
            let mut rhs = rhs_start.trim().to_owned();
            if rhs.starts_with('(') {
                while !rhs.contains(')') && idx < lines.len() {
                    rhs.push(' ');
                    rhs.push_str(lines[idx].trim());
                    idx += 1;
                }
            }
            let rhs = rhs
                .split_once(')')
                .map_or(rhs.as_str(), |(inside, _)| inside)
                .trim_start_matches('(');
            for part in rhs.split(',') {
                let part = part.trim();
                if part.is_empty() || part == "*" {
                    continue;
                }
                let (name, alias) = match part.split_once(" as ") {
                    Some((n, a)) => (n.trim(), a.trim()),
                    None => (part, part),
                };
                if !name.is_empty() && !alias.is_empty() {
                    imports.push(PythonImport::From {
                        dots,
                        module: module.clone(),
                        name: name.to_owned(),
                        alias: alias.to_owned(),
                    });
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("import ") {
            for part in rest.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let (module, alias) = match part.split_once(" as ") {
                    Some((m, a)) => (m.trim(), a.trim()),
                    None => {
                        let first = part.split('.').next().unwrap_or(part);
                        (part, first)
                    }
                };
                if !module.is_empty() && !alias.is_empty() {
                    imports.push(PythonImport::Direct {
                        module: module.to_owned(),
                        alias: alias.to_owned(),
                    });
                }
            }
        }
    }
    imports
}

fn resolve_django_view_candidates(
    cited_file: &str,
    view_ref: &DjangoViewRef,
    imports: &[PythonImport],
) -> Vec<ViewCandidate> {
    let mut out = Vec::new();
    let cited_dir = Path::new(cited_file)
        .parent()
        .unwrap_or_else(|| Path::new(""));
    if view_ref.segments.len() == 1 {
        let symbol = &view_ref.segments[0];
        out.push(ViewCandidate::Local {
            symbol: symbol.clone(),
            is_cbv: view_ref.is_cbv,
        });
        for imp in imports {
            if let PythonImport::From {
                dots,
                module,
                name,
                alias,
            } = imp
                && alias == symbol
            {
                let rel_paths = python_module_candidate_paths(cited_dir, *dots, module);
                out.push(ViewCandidate::Module {
                    rel_paths,
                    symbol: name.clone(),
                    is_cbv: view_ref.is_cbv,
                });
            }
        }
    } else {
        let head = &view_ref.segments[0];
        let tail = &view_ref.segments[1..];
        let symbol = tail.last().cloned().unwrap_or_default();
        let tail_mod = if tail.len() > 1 {
            tail[..tail.len() - 1].join(".")
        } else {
            String::new()
        };
        for imp in imports {
            match imp {
                PythonImport::From {
                    dots,
                    module,
                    name,
                    alias,
                } if alias == head => {
                    let combined = match (module.is_empty(), tail_mod.is_empty()) {
                        (true, true) => name.clone(),
                        (true, false) => format!("{name}.{tail_mod}"),
                        (false, true) => format!("{module}.{name}"),
                        (false, false) => format!("{module}.{name}.{tail_mod}"),
                    };
                    let rel_paths = python_module_candidate_paths(cited_dir, *dots, &combined);
                    out.push(ViewCandidate::Module {
                        rel_paths,
                        symbol: symbol.clone(),
                        is_cbv: view_ref.is_cbv,
                    });
                }
                PythonImport::Direct { module, alias } if alias == head => {
                    let combined = if tail_mod.is_empty() {
                        module.clone()
                    } else {
                        format!("{module}.{tail_mod}")
                    };
                    let rel_paths = python_module_candidate_paths(cited_dir, 0, &combined);
                    out.push(ViewCandidate::Module {
                        rel_paths,
                        symbol: symbol.clone(),
                        is_cbv: view_ref.is_cbv,
                    });
                }
                _ => {}
            }
        }
    }
    out
}

fn python_module_candidate_paths(cited_dir: &Path, dots: usize, module: &str) -> Vec<String> {
    let mut base = if dots > 0 {
        let mut dir = cited_dir.to_path_buf();
        for _ in 1..dots {
            if let Some(parent) = dir.parent() {
                dir = parent.to_path_buf();
            } else {
                return Vec::new();
            }
        }
        dir
    } else {
        std::path::PathBuf::new()
    };
    if !module.is_empty() {
        for seg in module.split('.') {
            if seg.is_empty() || seg == ".." || seg == "." {
                return Vec::new();
            }
            base.push(seg);
        }
    }
    let mut paths = Vec::new();
    let base_str = base.to_string_lossy().replace('\\', "/");
    if !base_str.is_empty() {
        paths.push(format!("{base_str}.py"));
        paths.push(format!("{base_str}/__init__.py"));
    }
    paths
}

fn line_indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn django_file_declares_method(
    masked_text: &str,
    symbol: &str,
    is_cbv: bool,
    method: &str,
) -> bool {
    if is_cbv {
        return python_class_blocks(masked_text).into_iter().any(|block| {
            let mut block_lines = block.text.lines();
            let Some(header) = block_lines.next() else {
                return false;
            };
            // Only top-level class definitions anchor CBVs.
            if line_indent(header) != 0 {
                return false;
            }
            let Some(after_class) = header.strip_prefix("class ") else {
                return false;
            };
            let class_name: String = after_class
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if class_name != symbol {
                return false;
            }
            let body_lines: Vec<&str> = block_lines.collect();
            let Some(body_indent) = body_lines
                .iter()
                .find(|l| !l.trim().is_empty())
                .map(|l| line_indent(l))
            else {
                return false;
            };
            // Match `def <method>(` / `async def <method>(` ONLY at the direct
            // class-body indentation (never nested helpers inside another method).
            let lower_method = method.to_ascii_lowercase();
            body_lines.iter().any(|line| {
                if line.trim().is_empty() || line_indent(line) != body_indent {
                    return false;
                }
                let trimmed = line.trim_start();
                let Some(rest) = trimmed
                    .strip_prefix("async def ")
                    .or_else(|| trimmed.strip_prefix("def "))
                else {
                    return false;
                };
                let fn_name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                fn_name.eq_ignore_ascii_case(&lower_method)
                    && rest[fn_name.len()..].trim_start().starts_with('(')
            })
        });
    }
    let lines: Vec<&str> = masked_text.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        // Only top-level function views (indent 0) anchor FBV routes.
        if line_indent(line) != 0 {
            continue;
        }
        let def_rest = line
            .strip_prefix("async def ")
            .or_else(|| line.strip_prefix("def "));
        let Some(rest) = def_rest else {
            continue;
        };
        let fn_name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if fn_name != symbol || !rest[fn_name.len()..].trim_start().starts_with('(') {
            continue;
        }
        let decorators = collect_decorators_above(&lines, idx);
        if decorators
            .iter()
            .any(|dec| decorator_allows_method(dec, method))
        {
            return true;
        }
    }
    false
}

/// Collect the contiguous top-level decorator expressions immediately above a
/// top-level `def` line (supporting multiline decorator calls such as
/// `@require_http_methods([...])`). Never crosses another function, class, or
/// statement above the decorator block.
fn collect_decorators_above(lines: &[&str], def_idx: usize) -> Vec<String> {
    let mut decorators = Vec::new();
    let mut i = def_idx;
    while i > 0 {
        i -= 1;
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if line_indent(line) == 0 && trimmed.starts_with('@') {
            let mut full = trimmed.to_owned();
            let mut j = i + 1;
            while paren_balance(&full) > 0 && j < def_idx {
                full.push(' ');
                full.push_str(lines[j].trim());
                j += 1;
            }
            if paren_balance(&full) == 0 {
                decorators.push(full);
            }
            continue;
        }
        let mut bal = paren_balance(trimmed);
        if bal < 0 {
            let mut candidate = trimmed.to_owned();
            let mut j = i;
            let mut found = None;
            while j > 0 && bal < 0 {
                j -= 1;
                let prev_line = lines[j];
                let prev = prev_line.trim();
                if prev.starts_with("def ")
                    || prev.starts_with("async def ")
                    || prev.starts_with("class ")
                {
                    break;
                }
                bal += paren_balance(prev);
                candidate = format!("{prev} {candidate}");
                if line_indent(prev_line) == 0 && prev.starts_with('@') {
                    if bal == 0 {
                        found = Some((j, candidate));
                    }
                    break;
                }
            }
            if let Some((at_idx, full)) = found {
                decorators.push(full);
                i = at_idx;
                continue;
            }
        }
        break;
    }
    decorators
}

/// Net `(`, `[` minus `)`, `]` outside Python string literals.
fn paren_balance(text: &str) -> isize {
    let bytes = text.as_bytes();
    let mut balance = 0isize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_string_literal_at(text, i, AnchorLanguage::Python) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' => balance += 1,
            b')' | b']' => balance -= 1,
            _ => {}
        }
        i = next_char_boundary(text, i);
    }
    balance
}

fn decorator_allows_method(decorator: &str, method: &str) -> bool {
    let Some(rest) = decorator.trim().strip_prefix('@') else {
        return false;
    };
    let name: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
        .collect();
    let short = name.rsplit('.').next().unwrap_or(&name);
    let upper = method.to_ascii_uppercase();
    match short {
        "require_GET" => upper == "GET",
        "require_POST" => upper == "POST",
        "require_safe" => upper == "GET" || upper == "HEAD",
        "require_http_methods" | "api_view" => {
            let Some(open) = rest.find('(') else {
                return false;
            };
            let Some(close) = matching_paren(rest, open, AnchorLanguage::Python) else {
                return false;
            };
            // Refuse trailing expressions such as `@require_http_methods(["GET"]) if cond else id`.
            if !rest[close + 1..].trim().is_empty() {
                return false;
            }
            let inner = rest[open + 1..close].trim();
            let kwarg_name = if short == "require_http_methods" {
                "request_method_list"
            } else {
                "http_method_names"
            };
            let expr = if let Some(after_kw) = inner
                .strip_prefix(kwarg_name)
                .and_then(|s| s.trim_start().strip_prefix('='))
            {
                after_kw.trim()
            } else {
                inner
            };
            let Some(body) = expr
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .or_else(|| expr.strip_prefix('(').and_then(|s| s.strip_suffix(')')))
            else {
                return false;
            };
            let mut matched = false;
            let mut seen_any = false;
            for item in split_top_level_args(body) {
                let Some((lit, after)) = string_literal_at(item, 0, AnchorLanguage::Python) else {
                    return false;
                };
                if !item[after..].trim().is_empty() {
                    return false;
                }
                seen_any = true;
                if lit.eq_ignore_ascii_case(&upper) {
                    matched = true;
                }
            }
            seen_any && matched
        }
        _ => false,
    }
}
