use super::*;

use crate::core::path_template::normalize_path_template;

pub(super) fn find_top_level_assign_eq(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let prev = if i > 0 { bytes[i - 1] } else { 0 };
                let next = bytes.get(i + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>' | b':') && next != b'=' {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// A Python `class ...:` indentation-scoped block (1-based line range).
pub(super) struct PythonClassBlock<'a> {
    start_line: usize,
    end_line: usize,
    pub(super) text: &'a str,
}

/// Line index (0-based within `text`) containing the colon ending a class
/// header that starts at `start_line`.
pub(super) fn python_class_header_end_line(
    text: &str,
    lines: &[(usize, usize)],
    start_line: usize,
) -> usize {
    let Some(&(start, _)) = lines.get(start_line) else {
        return start_line;
    };
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = start;
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after.max(i + 1);
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if depth == 0 => {
                return lines
                    .iter()
                    .position(|&(line_start, line_end)| line_start <= i && i <= line_end)
                    .unwrap_or(start_line);
            }
            _ => {}
        }
        i += 1;
    }
    start_line
}

/// Extract Python `class ...:` blocks from comment-stripped text. A block runs
/// from the `class` line through the last non-blank line indented deeper than
/// the `class` line.
pub(super) fn python_class_blocks(text: &str) -> Vec<PythonClassBlock<'_>> {
    let lines = line_ranges(text);
    let mut blocks = Vec::new();
    let mut i = 0usize;
    while i < lines.len() {
        let (start, end) = lines[i];
        let line = &text[start..end];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if trimmed.starts_with("class ") || trimmed.starts_with("class\t") {
            let header_end = python_class_header_end_line(text, &lines, i);
            let mut j = header_end + 1;
            let mut last_content = i;
            while j < lines.len() {
                let (line_start, line_end) = lines[j];
                let body_line = &text[line_start..line_end];
                if body_line.trim().is_empty() {
                    j += 1;
                    continue;
                }
                let body_trimmed = body_line.trim_start();
                let body_indent = body_line.len() - body_trimmed.len();
                if body_indent <= indent {
                    break;
                }
                last_content = j;
                j += 1;
            }
            blocks.push(PythonClassBlock {
                start_line: i + 1,
                end_line: last_content + 1,
                text: &text[start..lines[last_content].1],
            });
            i = last_content + 1;
        } else {
            i += 1;
        }
    }
    blocks
}

pub(super) struct PythonClassBodyLayout {
    body_start: usize,
    body_end: usize,
    body_indent: usize,
}

pub(super) fn python_class_body_layout(
    block: &str,
    lines: &[(usize, usize)],
) -> Option<PythonClassBodyLayout> {
    let first = lines.first()?;
    let first_line = &block[first.0..first.1];
    let trimmed = first_line.trim_start();
    if !(trimmed.starts_with("class ") || trimmed.starts_with("class\t")) {
        return None;
    }
    let class_indent = first_line.len() - trimmed.len();
    let header_end = python_class_header_end_line(block, lines, 0);
    let mut body_start = None;
    let mut body_indent = None;
    let mut body_end = header_end;
    let mut j = header_end + 1;
    while j < lines.len() {
        let line = &block[lines[j].0..lines[j].1];
        if line.trim().is_empty() {
            j += 1;
            continue;
        }
        let line_trimmed = line.trim_start();
        let indent = line.len() - line_trimmed.len();
        if indent <= class_indent {
            break;
        }
        if body_start.is_none() {
            body_start = Some(j);
            body_indent = Some(indent);
        }
        body_end = j;
        j += 1;
    }
    Some(PythonClassBodyLayout {
        body_start: body_start?,
        body_end,
        body_indent: body_indent?,
    })
}

pub(super) fn py_leading_ident(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut end = 0usize;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    &text[..end]
}

pub(super) fn python_def_line_name(trimmed: &str) -> Option<&str> {
    let rest = if let Some(after_async) = trimmed.strip_prefix("async") {
        if !after_async.starts_with(char::is_whitespace) {
            return None;
        }
        let after_async = after_async.trim_start();
        let after_def = after_async.strip_prefix("def")?;
        if !after_def.starts_with(char::is_whitespace) && !after_def.starts_with('(') {
            return None;
        }
        after_def
    } else {
        let after_def = trimmed.strip_prefix("def")?;
        if !after_def.starts_with(char::is_whitespace) && !after_def.starts_with('(') {
            return None;
        }
        after_def
    };
    let name = py_leading_ident(rest.trim_start());
    (!name.is_empty()).then_some(name)
}

pub(super) fn is_python_handler_method_name(name: &str) -> bool {
    matches!(
        name,
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "websocket"
    )
}

pub(super) fn py_matching_bracket(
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
    let mut i = open_idx;
    while i < bytes.len() {
        if let Some(after) = py_skip_string_at(text, i) {
            i = after.max(i + 1);
            continue;
        }
        if bytes[i] == open {
            depth += 1;
        } else if bytes[i] == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Split `text` on commas at bracket depth 0, skipping string literals.
pub(super) fn py_split_top_level_commas(text: &str) -> Vec<&str> {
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
            b',' if depth == 0 => {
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

/// Static route paths of a class `extra_urls = [...]` / `(...)` declaration.
///
/// Mirrors the adapter's `parse_extra_urls`: the bracket must directly follow
/// `=`, the region is split on top-level commas, and an element counts only
/// when it consists solely of static string literals (implicit concatenation
/// joined). Concatenation operands, f-strings, ternaries and other dynamic
/// elements are rejected rather than mined for literal fragments.
pub(super) fn python_extra_url_literal_paths(expr: &str) -> Vec<String> {
    let clean = py_strip_comments_preserve_len(expr);
    let trimmed = clean.trim();
    let (open, close) = match trimmed.as_bytes().first() {
        Some(b'[') => (b'[', b']'),
        Some(b'(') => (b'(', b')'),
        _ => return Vec::new(),
    };
    let Some(close_idx) = py_matching_bracket(trimmed, 0, open, close) else {
        return Vec::new();
    };
    let inner = &trimmed[1..close_idx];
    let empty = PythonConstMap::new();
    let mut paths = Vec::new();
    for element in py_split_top_level_commas(inner) {
        let element = element.trim();
        if element.is_empty() {
            continue;
        }
        if let Some(value) = py_eval_adjacent_string_literals(element, &empty, false) {
            paths.push(value);
        }
    }
    paths
}

/// Primary span-anchor extraction for a class `url =` value: evaluate the whole
/// RHS as a static Python expression with no module constants (plain string
/// literals, implicit concatenation, `+` concatenation of literals and
/// constant-only f-strings). A literal prefix of a dynamic expression
/// (`"/api/real" + suffix`, a ternary, ...) yields `None` instead of anchoring
/// the prefix.
pub(super) fn python_bare_url_literal(expr: &str) -> Option<String> {
    let clean = py_strip_comments_preserve_len(expr);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }
    eval_python_const_expr(trimmed, &PythonConstMap::new())
}

pub(super) struct PythonClassBodyRoutes {
    pub(super) paths: Vec<String>,
    url_folded: bool,
    pub(super) handler_names: Vec<String>,
}

/// Extract class-body-level route paths, handler method names, and whether
/// the class `url` RHS is a non-literal expression (folded constant). Method
/// bodies and nested classes are skipped by requiring class-body indentation.
pub(super) fn python_class_body_routes(
    block: &str,
    consts: &PythonConstMap,
    resolve_consts: bool,
) -> Option<PythonClassBodyRoutes> {
    let lines = line_ranges(block);
    let layout = python_class_body_layout(block, &lines)?;
    let mut last_url_path: Option<String> = None;
    let mut url_folded = false;
    let mut extra_paths: Vec<String> = Vec::new();
    let mut handler_names: Vec<String> = Vec::new();
    let mut idx = layout.body_start;
    while idx <= layout.body_end {
        let (line_start, line_end) = lines[idx];
        let line = &block[line_start..line_end];
        if line.trim().is_empty() {
            idx += 1;
            continue;
        }
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if indent != layout.body_indent {
            idx += 1;
            continue;
        }
        if let Some(name) = python_def_line_name(trimmed) {
            let lower = name.to_ascii_lowercase();
            if is_python_handler_method_name(&lower) && !handler_names.contains(&lower) {
                handler_names.push(lower);
            }
            idx += 1;
            continue;
        }
        let stmt_end = python_logical_statement_end(block, line_start).min(block.len());
        let stmt = &block[line_start..stmt_end];
        let stmt_trimmed = stmt.trim_start();
        let ident = py_leading_ident(stmt_trimmed);
        if ident == "url" || ident == "extra_urls" {
            let ident_start = stmt.len() - stmt_trimmed.len();
            let ident_end = ident_start + ident.len();
            if let Some(eq) = assignment_eq_position(stmt, ident_end) {
                let expr = stmt[eq + 1..].trim();
                if ident == "url" {
                    if resolve_consts {
                        let literal = eval_python_static_string_literal(expr);
                        url_folded = literal.is_none();
                        last_url_path = eval_python_const_expr(expr, consts);
                    } else {
                        url_folded = false;
                        last_url_path = python_bare_url_literal(expr);
                    }
                } else {
                    extra_paths = python_extra_url_literal_paths(expr);
                }
            }
        }
        let mut next = idx + 1;
        while next < lines.len() && lines[next].0 < stmt_end {
            next += 1;
        }
        idx = next.max(idx + 1);
    }
    let mut paths = Vec::new();
    if let Some(path) = last_url_path {
        paths.push(path);
    }
    for path in extra_paths {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    Some(PythonClassBodyRoutes {
        paths,
        url_folded,
        handler_names,
    })
}

pub(super) fn python_class_operation_anchor_matches(
    full_text: &str,
    consts: &PythonConstMap,
    start_line: u32,
    end_line: u32,
    method: &str,
    path: &str,
) -> bool {
    if method.is_empty() || path.is_empty() {
        return false;
    }
    let stripped_full = strip_comments(full_text, false);
    let span_lines: Vec<&str> = stripped_full.lines().collect();
    let first = (start_line as usize).saturating_sub(1);
    let last = (end_line as usize).min(span_lines.len());
    if first >= last {
        return false;
    }
    let span_text = span_lines[first..last].join("\n");
    if !handler_definition_matches(&span_text, method, AnchorLanguage::Python) {
        return false;
    }
    let blocks = python_class_blocks(&stripped_full);
    let Some(block) = blocks
        .iter()
        .filter(|block| {
            block.start_line <= start_line as usize && end_line as usize <= block.end_line
        })
        .min_by_key(|block| block.end_line - block.start_line)
    else {
        return false;
    };
    let Some(routes) = python_class_body_routes(block.text, consts, true) else {
        return false;
    };
    if !routes
        .handler_names
        .iter()
        .any(|name| name.eq_ignore_ascii_case(method))
    {
        return false;
    }
    // Mirror the adapter's fallback gate: only multi-method views or folded
    // constant URLs may be anchored from the full class block when the URL is
    // absent from the cited span. A single-method literal-URL view must carry
    // the URL in the cited span.
    if routes.handler_names.len() <= 1 && !routes.url_folded {
        return false;
    }
    routes.paths.iter().any(|candidate| candidate == path)
}

/// Whether `text` (comment-stripped) contains a FastAPI route decorator
/// (`@app.get("/x")`, `@router.post(...)`, `@router.api_route("/x",
/// methods=[...])`) with the expected method and path.
///
/// Decorator paths are matched exactly or as a non-root suffix of `path`, so a
/// router mounted under a prefix (`include_router(router, prefix="/api")`)
/// anchors on its local decorator path. Only `@` at the start of a line counts
/// (a real decorator), and string literals are skipped by the Python scanner.
pub(super) fn fastapi_operation_anchor_matches(text: &str, method: &str, path: &str) -> bool {
    if method.is_empty() || path.is_empty() {
        return false;
    }
    let spans = find_string_spans(text, AnchorLanguage::Python);
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'@' || occurrence_in_string(&spans, i, i + 1) {
            i = next_char_boundary(text, i);
            continue;
        }
        let line_start = text[..i].rfind('\n').map_or(0, |pos| pos + 1);
        if !text[line_start..i].trim().is_empty() {
            i = next_char_boundary(text, i);
            continue;
        }
        let callee_start = i + 1;
        let mut p = callee_start;
        // Advance by whole characters: a non-ASCII identifier character
        // (for example `@ràuter.get`) is multi-byte, and slicing at one of its
        // inner bytes would panic.
        for (offset, ch) in text[callee_start..].char_indices() {
            if is_ident_char_in(ch, AnchorLanguage::Python) || ch == '.' {
                p = callee_start + offset + ch.len_utf8();
            } else {
                break;
            }
        }
        let callee = text[callee_start..p].trim();
        if callee.is_empty() || !callee.contains('.') {
            i = next_char_boundary(text, i);
            continue;
        }
        let open = skip_py_ws(text, p);
        if bytes.get(open) != Some(&b'(') {
            i = next_char_boundary(text, i);
            continue;
        }
        let Some(close) = matching_paren(text, open, AnchorLanguage::Python) else {
            break;
        };
        let last = callee.rsplit('.').next().unwrap_or(callee);
        let method_matches = if last.eq_ignore_ascii_case(method) {
            true
        } else if last == "api_route" {
            fastapi_api_route_methods(text, open, close)
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(method))
        } else {
            false
        };
        if method_matches
            && let Some((start, end)) = fastapi_path_argument(text, open, close)
            && let Some((declared, after)) = string_literal_at(text, start, AnchorLanguage::Python)
            && after == end
            && fastapi_path_matches(
                path,
                declared,
                python_string_start_at(text, start).is_some_and(|literal| literal.is_f),
            )
        {
            return true;
        }
        i = close + 1;
    }
    aiohttp_operation_anchor_matches(text, method, path)
}

/// Whether `name` is an HTTP method supported by `aiohttp.web` route
/// registration APIs (excludes `"websocket"` and arbitrary identifiers).
fn is_aiohttp_http_method(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options"
    )
}

/// Whether `text` (comment-stripped) contains a generic `aiohttp.web` route
/// registration matching `method` and `path`:
/// - `app.router.add_<method>(path, ...)` / `router.add_route(method, path, ...)`
///   / `router.add_view(path, ViewClass, ...)`
/// - `web.<method>(path, ...)` / `aiohttp.web.<method>(path, ...)` /
///   `web.route(method, path, ...)` / `web.view(path, ViewClass, ...)`
/// - Bare `<method>` / `route` / `view` imported from `aiohttp.web` when
///   inside an `add_routes([...])` call
/// - `@routes.route(method, path, ...)` / `@routes.view(path, ...)`
///
/// Each balanced call is checked independently so a method from one route can
/// never combine with a path from another. Paths must match strictly after
/// template normalization and trailing-slash trimming (no loose suffix
/// matching), and only static literals or expressions resolvable from
/// constants defined in `text` itself are accepted.
///
/// For `@routes.view(...)`, `text` must contain the following `class ...:`
/// block defining `def <method>(`. For `add_view`/`web.view`, a non-empty
/// view class identifier is required and, whenever that `class <Name>:` block
/// appears in `text`, it must define `def <method>(`. (Cross-file or
/// distant `add_view`/`web.view` targets separated by more than 16 lines
/// cannot be checked by this stateless single-span predicate.)
pub(super) fn aiohttp_operation_anchor_matches(text: &str, method: &str, path: &str) -> bool {
    if !is_aiohttp_http_method(method) || path.is_empty() {
        return false;
    }
    let single_span_scans =
        std::collections::HashMap::from([(String::new(), scan_python_module("", text))]);
    let single_span_consts = python_consts::resolve_python_const_maps(&single_span_scans)
        .remove("")
        .unwrap_or_default();
    aiohttp_scan_range(
        text,
        0,
        text.len(),
        false,
        &single_span_consts,
        method,
        path,
    )
}

fn aiohttp_scan_range(
    text: &str,
    range_start: usize,
    range_end: usize,
    in_add_routes: bool,
    consts: &PythonConstMap,
    method: &str,
    path: &str,
) -> bool {
    let spans = find_string_spans(text, AnchorLanguage::Python);
    let bytes = text.as_bytes();
    let mut i = range_start;
    while i < range_end {
        let Some(ch) = text[i..range_end].chars().next() else {
            break;
        };
        if !(is_ident_char_in(ch, AnchorLanguage::Python) || ch == '.')
            || occurrence_in_string(&spans, i, i + ch.len_utf8())
        {
            i += ch.len_utf8();
            continue;
        }
        let start = i;
        let mut p = i;
        for (offset, c) in text[i..range_end].char_indices() {
            if is_ident_char_in(c, AnchorLanguage::Python) || c == '.' {
                p = i + offset + c.len_utf8();
            } else {
                break;
            }
        }
        let callee = text[start..p].trim();
        let open = skip_py_ws(text, p);
        if open >= range_end || bytes.get(open) != Some(&b'(') {
            i = p;
            continue;
        }
        let Some(close) = matching_paren(text, open, AnchorLanguage::Python) else {
            i = open + 1;
            continue;
        };
        let is_decorator = {
            let mut back = start;
            while back > 0 && bytes[back - 1].is_ascii_whitespace() && bytes[back - 1] != b'\n' {
                back -= 1;
            }
            back > 0
                && bytes[back - 1] == b'@'
                && text[text[..back - 1].rfind('\n').map_or(0, |pos| pos + 1)..back - 1]
                    .trim()
                    .is_empty()
        };
        if aiohttp_call_anchors(
            text,
            callee,
            open,
            close,
            is_decorator,
            in_add_routes,
            consts,
            method,
            path,
        ) {
            return true;
        }
        // Recurse into `app.add_routes([...])` so bare `from aiohttp.web import
        // get, post, route, view` calls anchor only inside `add_routes`.
        let last = callee.rsplit('.').next().unwrap_or(callee);
        if last == "add_routes"
            && aiohttp_scan_range(
                text,
                open + 1,
                close.min(range_end),
                true,
                consts,
                method,
                path,
            )
        {
            return true;
        }
        i = close + 1;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn aiohttp_call_anchors(
    text: &str,
    callee: &str,
    open: usize,
    close: usize,
    is_decorator: bool,
    in_add_routes: bool,
    consts: &PythonConstMap,
    method: &str,
    path: &str,
) -> bool {
    let last = callee.rsplit('.').next().unwrap_or(callee);
    let is_web_prefix = callee.starts_with("web.") || callee.starts_with("aiohttp.web.");
    let has_dot = callee.contains('.');

    if is_decorator && has_dot {
        if last == "view" {
            return aiohttp_arg_matches_path(text, open, close, 0, "path", consts, path)
                && aiohttp_decorator_view_defines_method(text, close, method);
        }
        if last == "route" {
            return aiohttp_arg_matches_method(text, open, close, 0, "method", consts, method)
                && aiohttp_arg_matches_path(text, open, close, 1, "path", consts, path);
        }
        return false;
    }

    if has_dot && let Some(suffix) = last.strip_prefix("add_") {
        if suffix == "view" {
            return aiohttp_arg_matches_path(text, open, close, 0, "path", consts, path)
                && aiohttp_view_call_matches_method(text, open, close, method);
        }
        if suffix == "route" {
            return aiohttp_arg_matches_method(text, open, close, 0, "method", consts, method)
                && aiohttp_arg_matches_path(text, open, close, 1, "path", consts, path);
        }
        if is_aiohttp_http_method(suffix) && suffix.eq_ignore_ascii_case(method) {
            return aiohttp_arg_matches_path(text, open, close, 0, "path", consts, path);
        }
        return false;
    }

    if is_web_prefix || (in_add_routes && !has_dot) {
        if last == "view" {
            return aiohttp_arg_matches_path(text, open, close, 0, "path", consts, path)
                && aiohttp_view_call_matches_method(text, open, close, method);
        }
        if last == "route" {
            return aiohttp_arg_matches_method(text, open, close, 0, "method", consts, method)
                && aiohttp_arg_matches_path(text, open, close, 1, "path", consts, path);
        }
        if is_aiohttp_http_method(last) && last.eq_ignore_ascii_case(method) {
            return aiohttp_arg_matches_path(text, open, close, 0, "path", consts, path);
        }
    }
    false
}

/// For `@routes.view(...)`, require the class block following the decorator in
/// `text` to define `def <method>(`.
fn aiohttp_decorator_view_defines_method(text: &str, close: usize, method: &str) -> bool {
    let after = &text[(close + 1).min(text.len())..];
    let Some(block) = python_class_blocks(after).into_iter().next() else {
        return false;
    };
    handler_definition_matches(block.text, method, AnchorLanguage::Python)
}

/// For `add_view(path, ViewClass)` / `web.view(path, ViewClass)`, require a
/// non-empty view class identifier and, if that class block is present in
/// `text`, require it to define `def <method>(`.
fn aiohttp_view_call_matches_method(text: &str, open: usize, close: usize, method: &str) -> bool {
    let Some((start, end)) = aiohttp_call_arg(text, open, close, 1, "handler") else {
        return false;
    };
    let handler = text[start..end].trim();
    if handler.is_empty()
        || !handler
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(is_ident_byte))
    {
        return false;
    }
    let class_name = handler.rsplit('.').next().unwrap_or(handler);
    for block in python_class_blocks(text) {
        let first_line = block.text.lines().next().unwrap_or("").trim_start();
        let rest = first_line
            .strip_prefix("class")
            .filter(|r| r.starts_with(char::is_whitespace))
            .map(str::trim_start)
            .unwrap_or("");
        if py_leading_ident(rest) == class_name {
            return handler_definition_matches(block.text, method, AnchorLanguage::Python);
        }
    }
    true
}

fn aiohttp_call_arg(
    text: &str,
    open: usize,
    close: usize,
    pos_idx: usize,
    kw: &str,
) -> Option<(usize, usize)> {
    let mut positional = 0usize;
    let mut kw_hit = None;
    let mut pos_hit = None;
    for (start, end) in fastapi_call_args(text, open, close) {
        let s = skip_py_ws(text, start);
        let e = trim_end_ws(text, s, end);
        if s >= e {
            continue;
        }
        let arg = &text[s..e];
        if let Some(eq_rel) = find_top_level_assign_eq(arg) {
            let name = arg[..eq_rel].trim();
            if !name.is_empty() && name.bytes().all(is_ident_byte) {
                if name == kw {
                    let val_start = skip_py_ws(text, s + eq_rel + 1);
                    kw_hit = Some((val_start, e));
                }
                continue;
            }
        }
        if positional == pos_idx {
            pos_hit = Some((s, e));
        }
        positional += 1;
    }
    kw_hit.or(pos_hit)
}

fn aiohttp_arg_matches_path(
    text: &str,
    open: usize,
    close: usize,
    pos_idx: usize,
    kw: &str,
    consts: &PythonConstMap,
    expected: &str,
) -> bool {
    let Some((start, end)) = aiohttp_call_arg(text, open, close, pos_idx, kw) else {
        return false;
    };
    let resolved = if let Some((declared, after)) =
        string_literal_at(text, start, AnchorLanguage::Python)
        && after == end
    {
        if python_string_start_at(text, start).is_some_and(|literal| literal.is_f) {
            return false;
        }
        declared.to_owned()
    } else if let Some(folded) = eval_python_const_expr(text[start..end].trim(), consts) {
        folded
    } else {
        return false;
    };
    let expected_norm = normalize_path_template(expected).path;
    let declared_norm = normalize_path_template(&resolved).path;
    trim_trailing_slash(&resolved) == trim_trailing_slash(expected)
        || trim_trailing_slash(&declared_norm) == trim_trailing_slash(&expected_norm)
}

fn aiohttp_arg_matches_method(
    text: &str,
    open: usize,
    close: usize,
    pos_idx: usize,
    kw: &str,
    consts: &PythonConstMap,
    expected: &str,
) -> bool {
    let Some((start, end)) = aiohttp_call_arg(text, open, close, pos_idx, kw) else {
        return false;
    };
    let raw = text[start..end].trim();
    if let Some((declared, after)) = string_literal_at(text, start, AnchorLanguage::Python)
        && after == end
    {
        let verb = declared.trim();
        return verb == "*"
            || (is_aiohttp_http_method(verb) && verb.eq_ignore_ascii_case(expected));
    }
    if let Some(folded) = eval_python_const_expr(raw, consts) {
        let verb = folded.trim();
        return verb == "*"
            || (is_aiohttp_http_method(verb) && verb.eq_ignore_ascii_case(expected));
    }
    // Support `hdrs.METH_GET` / `aiohttp.hdrs.METH_POST` / `METH_ANY`.
    let last = raw.rsplit('.').next().unwrap_or(raw).trim();
    if let Some(suffix) = last.strip_prefix("METH_") {
        return suffix == "ANY"
            || (is_aiohttp_http_method(suffix) && suffix.eq_ignore_ascii_case(expected));
    }
    false
}

pub(super) fn skip_py_ws(text: &str, mut pos: usize) -> usize {
    let bytes = text.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

/// Top-level comma-separated argument ranges between `open` and `close`.
pub(super) fn fastapi_call_args(text: &str, open: usize, close: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut start = open + 1;
    let mut i = open + 1;
    while i < close {
        if bytes[i] == b'\'' || bytes[i] == b'"' {
            match string_literal_at(text, i, AnchorLanguage::Python) {
                Some((_, after)) => {
                    i = after;
                    continue;
                }
                None => {
                    i += 1;
                    continue;
                }
            }
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                ranges.push((start, i));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((start, close));
    ranges
}

/// The range of the decorator's `path` argument: the first positional
/// argument, or `path=...`.
pub(super) fn fastapi_path_argument(
    text: &str,
    open: usize,
    close: usize,
) -> Option<(usize, usize)> {
    for (start, end) in fastapi_call_args(text, open, close) {
        let trimmed_start = skip_py_ws(text, start);
        let trimmed_end = trim_end_ws(text, trimmed_start, end);
        if trimmed_start >= trimmed_end {
            continue;
        }
        let arg = &text[trimmed_start..trimmed_end];
        if arg.starts_with("path") && arg["path".len()..].trim_start().starts_with('=') {
            let eq = trimmed_start + arg.find('=')?;
            let value_start = skip_py_ws(text, eq + 1);
            return Some((value_start, trimmed_end));
        }
        // A label after an argument without one cannot name the path.
        if arg.starts_with(['"', '\'']) || !arg.contains('=') {
            return Some((trimmed_start, trimmed_end));
        }
    }
    None
}

pub(super) fn trim_end_ws(text: &str, start: usize, mut end: usize) -> usize {
    let bytes = text.as_bytes();
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    end
}

/// HTTP methods listed in an `api_route(..., methods=[...])` decorator.
pub(super) fn fastapi_api_route_methods(text: &str, open: usize, close: usize) -> Vec<String> {
    let mut out = Vec::new();
    for (start, end) in fastapi_call_args(text, open, close) {
        let start = skip_py_ws(text, start);
        let end = trim_end_ws(text, start, end);
        let arg = &text[start..end];
        let Some(rest) = arg.strip_prefix("methods") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let bracket = skip_py_ws(rest, 0);
        let Some(rest) = rest[bracket..].strip_prefix('[') else {
            continue;
        };
        for entry in rest.split(',') {
            let entry = entry.trim().trim_end_matches(']').trim();
            if let Some((value, after)) = string_literal_at(
                entry,
                entry.find(['\'', '"']).unwrap_or(0),
                AnchorLanguage::Python,
            ) && after <= entry.len()
            {
                out.push(value.to_owned());
            }
        }
    }
    out
}

/// Whether a decorator path anchors the emitted (possibly prefixed) path.
pub(super) fn fastapi_path_matches(expected: &str, declared: &str, is_fstring: bool) -> bool {
    let expected_trimmed = trim_trailing_slash(expected);
    let declared_trimmed = trim_trailing_slash(declared);
    if expected_trimmed == declared_trimmed {
        return true;
    }
    if declared.is_empty() {
        return !expected_trimmed.is_empty();
    }
    if declared == "/" {
        return expected.ends_with('/') || expected_trimmed.is_empty();
    }
    if expected_trimmed.ends_with(declared_trimmed) {
        let cut = expected_trimmed.len() - declared_trimmed.len();
        if cut == 0
            || declared_trimmed.starts_with('/')
            || expected_trimmed.as_bytes().get(cut - 1) == Some(&b'/')
        {
            return true;
        }
    }
    let expected_norm = normalize_path_template(expected).path;
    let declared_norm = normalize_path_template(declared).path;
    if expected_norm == declared_norm
        || (!declared_norm.is_empty() && expected_norm.ends_with(&declared_norm))
    {
        return true;
    }
    is_fstring && fastapi_fstring_path_matches(expected, declared)
}

/// Whether `expected` matches a decorator path spelled as an f-string.
///
/// The citation gate sees only the decorator source, not the constants the
/// f-string interpolates, so each `{...}` interpolation is a wildcard while
/// every literal fragment must still match in order: a leading fragment is a
/// prefix, a trailing fragment a suffix, and middle fragments appear in
/// sequence. `{{`/`}}` are literal braces. A declaration with no non-empty
/// literal fragment (`f"{path}"`) carries no path evidence and never matches.
pub(super) fn fastapi_fstring_path_matches(expected: &str, declared: &str) -> bool {
    let Some(fragments) = fastapi_fstring_fragments(declared) else {
        return false;
    };
    if fragments.len() == 1 {
        // No interpolation: the f-string is a plain literal path.
        return expected.trim_end_matches('/') == fragments[0].trim_end_matches('/');
    }
    let last = fragments.len() - 1;
    let mut position = 0usize;
    for (idx, fragment) in fragments.iter().enumerate() {
        if fragment.is_empty() {
            continue;
        }
        if idx == 0 {
            if !expected.starts_with(fragment.as_str()) {
                return false;
            }
            position = fragment.len();
        } else if idx == last {
            if !expected[position..].ends_with(fragment.as_str()) {
                return false;
            }
        } else {
            let Some(offset) = expected[position..].find(fragment.as_str()) else {
                return false;
            };
            position += offset + fragment.len();
        }
    }
    true
}

/// Literal fragments of an f-string path between its interpolations.
pub(super) fn fastapi_fstring_fragments(declared: &str) -> Option<Vec<String>> {
    let bytes = declared.as_bytes();
    let mut fragments = vec![String::new()];
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' if bytes.get(i + 1) == Some(&b'{') => {
                fragments.last_mut()?.push('{');
                i += 2;
            }
            b'}' if bytes.get(i + 1) == Some(&b'}') => {
                fragments.last_mut()?.push('}');
                i += 2;
            }
            b'{' => {
                let close = fastapi_fstring_expr_end(declared, i + 1)?;
                fragments.push(String::new());
                i = close + 1;
            }
            b'}' => return None,
            _ => {
                let ch = declared[i..].chars().next()?;
                fragments.last_mut()?.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    (!fragments.iter().all(String::is_empty)).then_some(fragments)
}

/// Offset of the `}` closing an f-string interpolation, skipping nested
/// brackets and Python string literals.
pub(super) fn fastapi_fstring_expr_end(content: &str, start: usize) -> Option<usize> {
    let bytes = content.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' => {
                let (_, after) = string_literal_at(content, i, AnchorLanguage::Python)?;
                i = after;
            }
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

pub(super) fn trim_trailing_slash(path: &str) -> &str {
    if path.len() > 1 {
        path.trim_end_matches('/')
    } else {
        path
    }
}
