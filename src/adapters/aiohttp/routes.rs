//! Generic `aiohttp.web` route discovery.
//!
//! Recognizes:
//! - `app.router.add_get|post|put|patch|delete|head|options(path, handler, ...)`
//! - `app.router.add_route(method, path, handler, ...)` (including `"*"`)
//! - `app.router.add_view(path, ViewClass, ...)`
//! - `app.add_routes([web.get(path, handler, ...), ...])` (and `web.route`,
//!   `web.view`, or bare imports from `aiohttp.web`)
//! - `web.RouteTableDef` with `@routes.get(path, ...)` ..
//!   `@routes.options(path, ...)`, `@routes.route(method, path, ...)`, and
//!   `@routes.view(path, ...)`
//! - `web.View` subclasses (`async def get|post|...`) registered via any of
//!   the view forms above.
//!
//! Classes inheriting from Home Assistant view bases (`HomeAssistantView`,
//! `HomeAssistantWebSocketView`, `HomeAssistantWebSocket`) are skipped so
//! `python-aiohttp` never duplicates `python-ha` views on HA repositories.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use crate::adapters::{
    AdapterDiscovery, AdapterError, AdapterExclusion, AdapterRoute, DiscoverOptions, GlobPattern,
    path_template::normalize_path_template, route_key,
};
use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::is_valid_route_path;
use crate::io::citation_reader::{resolve_python_const_maps_for_repo, scan_python_module};

use super::annotations::{
    augment_handler_schema_seeds, collect_body_schema_seeds, collect_return_seed_index,
    parse_handler_annotations,
};
use super::citations::{
    DYNAMIC_PATH, REASON_DYNAMIC_URL, REASON_HANDLER_SPAN_CAP, REASON_INVALID_URL,
    REASON_OPERATION_ANCHOR, REASON_UNSUPPORTED_PATH_TEMPLATE, build_citation, push_exclusion,
    select_aiohttp_operation_citation, span_fits,
};
use super::consts::{PyConstMap, eval_string_expr};
use super::detect::collect_py_files;
use super::ha_views::{
    ClassId, ClassIndex, ParsedFile, ResolvedView, class_chain, class_index, lookup_class,
    ordered_methods, parse_file_with_consts, resolve_views,
};
use super::lexer::{
    METHOD_ORDER, MaskedLine, find_assignment_eq, find_colon_after, find_matching_bracket,
    is_dotted_identifier, is_ident_byte, is_ident_start, keyword_rest, last_dotted_component,
    leading_ident, line_for_joined_offset, logical_statement_end, masked_joined_offset,
    method_for_name, method_for_verb, scan_ident_end, skip_ws, split_top_level_elements,
    strip_py_comments_preserve_len,
};
use super::schemas::{collect_schema_drafts, discover_schemas};

#[derive(Debug, Clone)]
struct FunctionDecl {
    file: usize,
    name: String,
    def_line: usize,
    sig_end_line: usize,
    schema_seeds: Vec<String>,
    schema_seed_unknown: bool,
}

#[derive(Debug, Clone)]
enum RouteTarget {
    /// A single HTTP method (or `None` for `"*"`).
    Method(Option<Method>),
    /// A `web.View` class registration (`add_view`, `web.view`, `@routes.view`).
    View,
}

#[derive(Debug, Clone)]
struct CallArg<'a> {
    name: Option<&'a str>,
    value: &'a str,
}

struct AiohttpFileMeta {
    /// Variable names bound to `web.RouteTableDef()` / `RouteTableDef()`.
    route_tables: HashSet<String>,
    /// Local names bound by `from aiohttp.web import ...`.
    web_imports: HashMap<String, String>,
    /// Top-level / module functions indexed by name.
    functions: Vec<FunctionDecl>,
}

struct RouteEmission<'a> {
    file_idx: usize,
    decl_start: usize,
    decl_end: usize,
    context_end: Option<usize>,
    target: RouteTarget,
    path_expr: &'a str,
    handler_name: Option<String>,
    view_name: Option<String>,
    inline_handler: Option<&'a FunctionDecl>,
    inline_class: Option<ClassId>,
}

struct DiscoveryContext<'a> {
    files: &'a [ParsedFile],
    resolved_views: &'a [Vec<ResolvedView>],
    classes: &'a ClassIndex,
    functions: &'a HashMap<String, Vec<FunctionDecl>>,
    consts: &'a [PyConstMap],
    routes: Vec<AdapterRoute>,
    exclusions: Vec<AdapterExclusion>,
    seen_routes: HashSet<RouteKey>,
    seen_exclusions: HashSet<RouteKey>,
}

pub(crate) fn discover_aiohttp(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> Result<AdapterDiscovery, AdapterError> {
    let (py_files, exclusions) =
        collect_py_files(repo, includes, options.include_tests, "python-aiohttp")?;
    let mut sources = Vec::with_capacity(py_files.len());
    for (rel, path) in py_files {
        let source = fs::read_to_string(&path).map_err(|err| {
            AdapterError::new(format!("python-aiohttp: failed to read {rel}: {err}"))
        })?;
        sources.push((rel, source));
    }
    let const_maps = resolve_python_const_maps_for_repo(repo, &sources);
    let mut parsed = Vec::with_capacity(sources.len());
    for ((rel, source), consts) in sources.iter().zip(const_maps.iter()) {
        parsed.push(parse_file_with_consts(rel, source, consts));
    }
    let schema_names: HashSet<String> = collect_schema_drafts(&parsed)
        .into_iter()
        .map(|draft| draft.name)
        .collect();
    augment_handler_schema_seeds(&mut parsed, &schema_names);
    let return_index = collect_return_seed_index(&parsed);

    let mut metas = Vec::with_capacity(parsed.len());
    let mut func_index: HashMap<String, Vec<FunctionDecl>> = HashMap::new();
    for (file_idx, file) in parsed.iter().enumerate() {
        let meta = collect_file_meta(
            file_idx,
            file,
            &sources[file_idx].1,
            &return_index,
            &schema_names,
        );
        for func in &meta.functions {
            func_index
                .entry(func.name.clone())
                .or_default()
                .push(func.clone());
        }
        metas.push(meta);
    }

    let resolved_views = resolve_views(&parsed);
    let classes = class_index(&parsed);
    let mut ctx = DiscoveryContext {
        files: &parsed,
        resolved_views: &resolved_views,
        classes: &classes,
        functions: &func_index,
        consts: &const_maps,
        routes: Vec::new(),
        exclusions,
        seen_routes: HashSet::new(),
        seen_exclusions: HashSet::new(),
    };

    for (file_idx, file) in parsed.iter().enumerate() {
        let meta = &metas[file_idx];
        scan_decorator_routes(file_idx, file, meta, &mut ctx);
        scan_call_routes(file_idx, file, meta, &mut ctx);
    }

    // A discovered route wins over a route exclusion for the same canonical
    // key; test-code source exclusions are path records, not route keys.
    ctx.exclusions.retain(|exclusion| {
        exclusion.is_test_code()
            || !ctx
                .seen_routes
                .contains(&route_key(exclusion.method, &exclusion.path))
    });

    let schemas = discover_schemas(&parsed);
    Ok(AdapterDiscovery {
        routes: ctx.routes,
        schemas,
        exclusions: ctx.exclusions,
        ..AdapterDiscovery::empty()
    })
}

fn collect_file_meta(
    file_idx: usize,
    file: &ParsedFile,
    source: &str,
    return_index: &HashMap<String, Vec<String>>,
    schema_names: &HashSet<String>,
) -> AiohttpFileMeta {
    let mut web_imports = HashMap::new();
    for binding in scan_python_module(&file.rel, source).imports() {
        if !binding.is_module
            && (binding.module == "aiohttp.web" || binding.module.starts_with("aiohttp.web."))
        {
            web_imports.insert(binding.alias.clone(), binding.imported.clone());
        }
    }

    let mut route_tables = HashSet::new();
    let mut functions = Vec::new();
    for (line_idx, masked_line) in file.masked.iter().enumerate() {
        if !masked_line.statement {
            continue;
        }
        let text = &masked_line.text;
        let trimmed = text.trim_start();
        if masked_line.indent == 0
            && let Some(eq) = find_assignment_eq(text, 0)
        {
            let lhs = text[..eq].trim();
            let rhs_end = logical_statement_end(&file.masked, line_idx);
            let rhs = file.lines[line_idx..=rhs_end].join("\n");
            let rhs_expr = rhs.get(eq + 1..).unwrap_or("").trim();
            if is_route_table_def_expr(rhs_expr, &web_imports) {
                let name = leading_ident(lhs);
                if !name.is_empty() {
                    route_tables.insert(name.to_owned());
                }
            }
        }
        if masked_line.indent == 0
            && let Some(func) =
                parse_top_level_function(file_idx, file, line_idx, return_index, schema_names)
        {
            functions.push(func);
        } else if trimmed.starts_with("def ") || trimmed.starts_with("async ") {
            // Also record indented non-class functions? No: top-level handlers
            // and functions passed by name are module-level; methods on
            // `web.View` live in `file.classes`.
        }
    }

    AiohttpFileMeta {
        route_tables,
        web_imports,
        functions,
    }
}

fn is_route_table_def_expr(rhs: &str, web_imports: &HashMap<String, String>) -> bool {
    let trimmed = rhs.trim();
    let Some(open) = trimmed.find('(') else {
        return false;
    };
    let callee = trimmed[..open].trim();
    let last = last_dotted_component(callee);
    if callee.contains('.') {
        last == "RouteTableDef"
    } else {
        web_imports
            .get(callee)
            .is_some_and(|orig| orig == "RouteTableDef")
    }
}

fn parse_top_level_function(
    file_idx: usize,
    file: &ParsedFile,
    line_idx: usize,
    return_index: &HashMap<String, Vec<String>>,
    schema_names: &HashSet<String>,
) -> Option<FunctionDecl> {
    let text = &file.masked[line_idx].text;
    let trimmed = text.trim_start();
    if let Some(rest) = keyword_rest(trimmed, "async") {
        keyword_rest(rest.trim_start(), "def")?;
    } else {
        keyword_rest(trimmed, "def")?;
    }
    let def_pos = text.find("def")?;
    if def_pos > 0 && is_ident_byte(text.as_bytes()[def_pos - 1]) {
        return None;
    }
    let name_start = skip_ws(text, def_pos + "def".len());
    let name_end = scan_ident_end(text, name_start);
    let name = &text[name_start..name_end];
    if name.is_empty() {
        return None;
    }
    let open_col = name_end + text[name_end..].find('(')?;
    let close = find_matching_bracket(&file.masked, line_idx, open_col, b'(', b')')?;
    let sig_end_line = find_colon_after(&file.masked, close)?;
    let def_indent = file.masked[line_idx].indent;
    let body_end_line = file.masked[sig_end_line + 1..]
        .iter()
        .position(|line| line.statement && line.indent <= def_indent)
        .map_or(file.masked.len(), |offset| sig_end_line + 1 + offset);
    let (mut schema_seeds, schema_seed_unknown) = parse_handler_annotations(
        &file.masked,
        &file.lines,
        line_idx,
        open_col,
        close,
        sig_end_line,
        &file.framework_imports,
    );
    let added = collect_body_schema_seeds(
        file,
        sig_end_line,
        body_end_line,
        return_index,
        schema_names,
    );
    if !added.is_empty() {
        schema_seeds.extend(added);
        schema_seeds.sort();
        schema_seeds.dedup();
    }
    Some(FunctionDecl {
        file: file_idx,
        name: name.to_owned(),
        def_line: line_idx,
        sig_end_line,
        schema_seeds,
        schema_seed_unknown,
    })
}

fn scan_decorator_routes(
    file_idx: usize,
    file: &ParsedFile,
    meta: &AiohttpFileMeta,
    ctx: &mut DiscoveryContext<'_>,
) {
    if meta.route_tables.is_empty() {
        return;
    }
    let mut pending: Vec<(usize, usize, String, String)> = Vec::new();
    let mut pending_indent: Option<usize> = None;
    let mut line_idx = 0usize;
    while line_idx < file.masked.len() {
        if !file.masked[line_idx].statement {
            line_idx += 1;
            continue;
        }
        let indent = file.masked[line_idx].indent;
        let trimmed = file.masked[line_idx].text.trim_start();
        if trimmed.starts_with('@') {
            if pending_indent.is_some() && pending_indent != Some(indent) {
                pending.clear();
            }
            pending_indent = Some(indent);
            let leading = file.masked[line_idx].text.len() - trimmed.len();
            let at_col = leading + 1;
            let callee_start = skip_ws(&file.masked[line_idx].text, at_col);
            let mut p = callee_start;
            while p < file.masked[line_idx].text.len() {
                let b = file.masked[line_idx].text.as_bytes()[p];
                if is_ident_byte(b) || b == b'.' {
                    p += 1;
                } else {
                    break;
                }
            }
            let callee = file.masked[line_idx].text[callee_start..p]
                .trim()
                .to_owned();
            let open_col = skip_ws(&file.masked[line_idx].text, p);
            if file.masked[line_idx].text.as_bytes().get(open_col) == Some(&b'(')
                && let Some((close_line, close_col)) =
                    find_matching_bracket(&file.masked, line_idx, open_col, b'(', b')')
            {
                let args = join_paren_args(
                    &file.lines,
                    &file.masked,
                    line_idx,
                    open_col,
                    close_line,
                    close_col,
                );
                pending.push((line_idx, close_line, callee, args));
                line_idx = close_line + 1;
                continue;
            }
            let end = logical_statement_end(&file.masked, line_idx);
            line_idx = end + 1;
            continue;
        }
        if !pending.is_empty() && pending_indent == Some(indent) {
            let inline_func = meta.functions.iter().find(|func| func.def_line == line_idx);
            let inline_class = file
                .classes
                .iter()
                .position(|class| class.header_line == line_idx)
                .map(|class_idx| ClassId {
                    file: file_idx,
                    class: class_idx,
                });
            let context_end = inline_func
                .map(|func| func.sig_end_line)
                .or_else(|| inline_class.map(|id| file.classes[id.class].header_line));
            for (decl_start, decl_end, callee, args_raw) in pending.drain(..) {
                let Some((obj, method_name)) = callee.rsplit_once('.') else {
                    continue;
                };
                if !meta.route_tables.contains(obj.trim()) {
                    continue;
                }
                let args = parse_call_args(&args_raw);
                let view_name = find_kw_arg(&args, "name")
                    .and_then(|expr| eval_string_expr(expr, &ctx.consts[file_idx]));
                let (target, path_expr) = if method_name == "view" {
                    let Some(path) = get_arg(&args, 0, "path") else {
                        continue;
                    };
                    (RouteTarget::View, path)
                } else if method_name == "route" {
                    let Some(method_expr) = get_arg(&args, 0, "method") else {
                        continue;
                    };
                    let Some(path) = get_arg(&args, 1, "path") else {
                        continue;
                    };
                    let Some(parsed_method) =
                        parse_route_method(method_expr, &ctx.consts[file_idx])
                    else {
                        continue;
                    };
                    (RouteTarget::Method(parsed_method), path)
                } else if let Some(method) = method_for_name(method_name) {
                    let Some(path) = get_arg(&args, 0, "path") else {
                        continue;
                    };
                    (RouteTarget::Method(Some(method)), path)
                } else {
                    continue;
                };
                emit_route(
                    ctx,
                    RouteEmission {
                        file_idx,
                        decl_start,
                        decl_end,
                        context_end,
                        target,
                        path_expr,
                        handler_name: None,
                        view_name,
                        inline_handler: inline_func,
                        inline_class,
                    },
                );
            }
            pending_indent = None;
        } else if !pending.is_empty() {
            pending.clear();
            pending_indent = None;
        }
        line_idx += 1;
    }
}

fn scan_call_routes(
    file_idx: usize,
    file: &ParsedFile,
    meta: &AiohttpFileMeta,
    ctx: &mut DiscoveryContext<'_>,
) {
    let mut line_idx = 0usize;
    while line_idx < file.masked.len() {
        if !file.masked[line_idx].statement {
            line_idx += 1;
            continue;
        }
        let stmt_end = logical_statement_end(&file.masked, line_idx);
        let trimmed = file.masked[line_idx].text.trim_start();
        if trimmed.starts_with('@')
            || keyword_rest(trimmed, "class").is_some()
            || keyword_rest(trimmed, "import").is_some()
            || keyword_rest(trimmed, "from").is_some()
        {
            line_idx = stmt_end + 1;
            continue;
        }
        let joined_masked = file.masked[line_idx..=stmt_end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let joined_orig = file.lines[line_idx..=stmt_end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        scan_calls_in_text(file_idx, line_idx, &joined_masked, &clean_orig, meta, ctx);
        line_idx = stmt_end + 1;
    }
}

fn scan_calls_in_text(
    file_idx: usize,
    base_line: usize,
    masked: &str,
    orig: &str,
    meta: &AiohttpFileMeta,
    ctx: &mut DiscoveryContext<'_>,
) {
    let bytes = masked.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        let mut p = scan_ident_end(masked, i);
        while p < bytes.len() {
            let dot = skip_ws(masked, p);
            if bytes.get(dot) != Some(&b'.') {
                break;
            }
            let next = skip_ws(masked, dot + 1);
            if !bytes.get(next).is_some_and(|b| is_ident_start(*b)) {
                break;
            }
            p = scan_ident_end(masked, next);
        }
        let callee = masked[start..p].trim();
        let open = skip_ws(masked, p);
        if bytes.get(open) != Some(&b'(') {
            i = p;
            continue;
        }
        let Some(close) = matching_delim_str(masked, open, b'(', b')') else {
            i = open + 1;
            continue;
        };
        let call_start_line = line_for_joined_offset(base_line, orig, start);
        let call_end_line = line_for_joined_offset(base_line, orig, close);
        let raw_args = &orig[open + 1..close];
        if let Some((target, path_expr, handler_expr, view_name)) =
            classify_route_call(callee, raw_args, meta, &ctx.consts[file_idx])
        {
            let handler_name = handler_expr.and_then(extract_handler_name);
            emit_route(
                ctx,
                RouteEmission {
                    file_idx,
                    decl_start: call_start_line,
                    decl_end: call_end_line,
                    context_end: None,
                    target,
                    path_expr,
                    handler_name,
                    view_name,
                    inline_handler: None,
                    inline_class: None,
                },
            );
            i = close + 1;
            continue;
        }
        // Recurse into argument list for `app.add_routes([web.get(...), ...])`
        // or standalone lists of `web.get(...)` calls.
        let last = last_dotted_component(callee);
        if last == "add_routes" {
            scan_calls_in_text(
                file_idx,
                line_for_joined_offset(base_line, orig, open + 1),
                &masked[open + 1..close],
                &orig[open + 1..close],
                meta,
                ctx,
            );
            i = close + 1;
            continue;
        }
        i = open + 1;
    }
}

fn matching_delim_str(text: &str, open_idx: usize, open: u8, close: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx) != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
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

fn classify_route_call<'a>(
    callee: &str,
    raw_args: &'a str,
    meta: &AiohttpFileMeta,
    consts: &PyConstMap,
) -> Option<(RouteTarget, &'a str, Option<&'a str>, Option<String>)> {
    let last = last_dotted_component(callee);
    let args = parse_call_args(raw_args);
    let view_name = find_kw_arg(&args, "name").and_then(|expr| eval_string_expr(expr, consts));

    // `app.router.add_get(path, handler)` .. `add_options`, `add_route`, `add_view`
    if callee.contains('.') {
        if let Some(method_suffix) = last.strip_prefix("add_") {
            if method_suffix == "view" {
                let path = get_arg(&args, 0, "path")?;
                let handler = get_arg(&args, 1, "handler");
                return Some((RouteTarget::View, path, handler, view_name));
            }
            if method_suffix == "route" {
                let method_expr = get_arg(&args, 0, "method")?;
                let path = get_arg(&args, 1, "path")?;
                let handler = get_arg(&args, 2, "handler");
                let parsed = parse_route_method(method_expr, consts)?;
                return Some((RouteTarget::Method(parsed), path, handler, view_name));
            }
            if let Some(method) = method_for_name(method_suffix) {
                let path = get_arg(&args, 0, "path")?;
                let handler = get_arg(&args, 1, "handler");
                return Some((RouteTarget::Method(Some(method)), path, handler, view_name));
            }
        }
        // `web.get(path, handler)` / `aiohttp.web.post(...)` / `web.route(...)` / `web.view(...)`
        let is_web_prefix = callee.starts_with("web.") || callee.starts_with("aiohttp.web.");
        if is_web_prefix {
            if last == "view" {
                let path = get_arg(&args, 0, "path")?;
                let handler = get_arg(&args, 1, "handler");
                return Some((RouteTarget::View, path, handler, view_name));
            }
            if last == "route" {
                let method_expr = get_arg(&args, 0, "method")?;
                let path = get_arg(&args, 1, "path")?;
                let handler = get_arg(&args, 2, "handler");
                let parsed = parse_route_method(method_expr, consts)?;
                return Some((RouteTarget::Method(parsed), path, handler, view_name));
            }
            if let Some(method) = method_for_name(last) {
                let path = get_arg(&args, 0, "path")?;
                let handler = get_arg(&args, 1, "handler");
                return Some((RouteTarget::Method(Some(method)), path, handler, view_name));
            }
        }
    } else if let Some(imported) = meta.web_imports.get(callee) {
        if imported == "view" {
            let path = get_arg(&args, 0, "path")?;
            let handler = get_arg(&args, 1, "handler");
            return Some((RouteTarget::View, path, handler, view_name));
        }
        if imported == "route" {
            let method_expr = get_arg(&args, 0, "method")?;
            let path = get_arg(&args, 1, "path")?;
            let handler = get_arg(&args, 2, "handler");
            let parsed = parse_route_method(method_expr, consts)?;
            return Some((RouteTarget::Method(parsed), path, handler, view_name));
        }
        if let Some(method) = method_for_name(imported) {
            let path = get_arg(&args, 0, "path")?;
            let handler = get_arg(&args, 1, "handler");
            return Some((RouteTarget::Method(Some(method)), path, handler, view_name));
        }
    }
    None
}

fn parse_route_method(expr: &str, consts: &PyConstMap) -> Option<Option<Method>> {
    let trimmed = expr.trim();
    if let Some(value) = eval_string_expr(trimmed, consts) {
        if value.trim() == "*" {
            return Some(None);
        }
        return method_for_verb(&value).map(Some);
    }
    // Common `aiohttp.hdrs.METH_*` constants
    let last = last_dotted_component(trimmed);
    if let Some(suffix) = last.strip_prefix("METH_") {
        if suffix == "ANY" {
            return Some(None);
        }
        return method_for_verb(suffix).map(Some);
    }
    None
}

fn extract_handler_name(expr: &str) -> Option<String> {
    let trimmed = expr.trim();
    if is_dotted_identifier(trimmed) {
        Some(last_dotted_component(trimmed).to_owned())
    } else {
        None
    }
}

fn join_paren_args(
    lines: &[String],
    masked: &[MaskedLine],
    open_line: usize,
    open_col: usize,
    close_line: usize,
    close_col: usize,
) -> String {
    let joined_orig = lines[open_line..=close_line].join("\n");
    let clean_orig = strip_py_comments_preserve_len(&joined_orig);
    let open_off = masked_joined_offset(masked, open_line, open_line, open_col);
    let close_off = masked_joined_offset(masked, open_line, close_line, close_col);
    clean_orig[open_off + 1..close_off].to_owned()
}

fn parse_call_args(raw: &str) -> Vec<CallArg<'_>> {
    let mut out = Vec::new();
    for (start, end) in split_top_level_elements(raw, 0, raw.len()) {
        let part = raw[start..end].trim();
        if part.is_empty() {
            continue;
        }
        if let Some(eq) = find_assignment_eq(part, 0) {
            let key = part[..eq].trim();
            if !key.is_empty() && key.bytes().all(is_ident_byte) {
                out.push(CallArg {
                    name: Some(key),
                    value: part[eq + 1..].trim(),
                });
                continue;
            }
        }
        out.push(CallArg {
            name: None,
            value: part,
        });
    }
    out
}

fn get_arg<'a>(args: &[CallArg<'a>], index: usize, kw: &str) -> Option<&'a str> {
    if let Some(value) = find_kw_arg(args, kw) {
        return Some(value);
    }
    let mut positional = 0usize;
    for arg in args {
        if arg.name.is_none() {
            if positional == index {
                return Some(arg.value);
            }
            positional += 1;
        }
    }
    None
}

fn find_kw_arg<'a>(args: &[CallArg<'a>], kw: &str) -> Option<&'a str> {
    args.iter()
        .find(|arg| arg.name == Some(kw))
        .map(|arg| arg.value)
}

fn is_ha_view_class(ctx: &DiscoveryContext<'_>, id: ClassId) -> bool {
    ctx.resolved_views[id.file][id.class].is_view
}

fn is_web_view_class(ctx: &DiscoveryContext<'_>, id: ClassId) -> bool {
    let chain = class_chain(ctx.files, ctx.classes, id);
    chain.iter().any(|owner| {
        ctx.files[owner.file].classes[owner.class]
            .bases
            .iter()
            .any(|base| base == "View")
    })
}

fn emit_route(ctx: &mut DiscoveryContext<'_>, emission: RouteEmission<'_>) {
    let file = &ctx.files[emission.file_idx];
    let Some(path) = eval_string_expr(emission.path_expr, &ctx.consts[emission.file_idx]) else {
        let method = match emission.target {
            RouteTarget::Method(Some(method)) => method,
            RouteTarget::Method(None) | RouteTarget::View => Method::Get,
        };
        push_exclusion(
            &mut ctx.exclusions,
            &mut ctx.seen_exclusions,
            method,
            DYNAMIC_PATH,
            REASON_DYNAMIC_URL,
        );
        return;
    };
    if !is_valid_route_path(&path) {
        let method = match emission.target {
            RouteTarget::Method(Some(method)) => method,
            RouteTarget::Method(None) | RouteTarget::View => Method::Get,
        };
        push_exclusion(
            &mut ctx.exclusions,
            &mut ctx.seen_exclusions,
            method,
            &path,
            REASON_INVALID_URL,
        );
        return;
    }
    let template = normalize_path_template(&path);
    if !template.is_expressible() {
        let method = match emission.target {
            RouteTarget::Method(Some(method)) => method,
            RouteTarget::Method(None) | RouteTarget::View => Method::Get,
        };
        push_exclusion(
            &mut ctx.exclusions,
            &mut ctx.seen_exclusions,
            method,
            &path,
            REASON_UNSUPPORTED_PATH_TEMPLATE,
        );
        return;
    }

    // Resolve class target if this is `add_view` / `web.view` / `@routes.view`
    // or if `handler_name` names a `web.View` subclass.
    let target_class = emission.inline_class.or_else(|| {
        emission
            .handler_name
            .as_deref()
            .and_then(|name| lookup_class(ctx.classes, emission.file_idx, name))
    });

    if let Some(class_id) = target_class
        && (matches!(emission.target, RouteTarget::View) || is_web_view_class(ctx, class_id))
    {
        if is_ha_view_class(ctx, class_id) {
            // Never duplicate Home Assistant views inside `python-aiohttp`.
            return;
        }
        // Only `add_view` / `web.view` / `@routes.view` and wildcard
        // `add_route("*", ...)` expand to every method on the view class.
        // A method-specific registration like `app.router.add_get("/x", View)`
        // binds only that HTTP method.
        let allowed_method = match emission.target {
            RouteTarget::Method(Some(m)) => Some(m),
            RouteTarget::Method(None) | RouteTarget::View => None,
        };
        let view = &ctx.resolved_views[class_id.file][class_id.class];
        let methods = ordered_methods(&view.methods);
        for owned in methods {
            let method = owned.decl.method;
            if allowed_method.is_some_and(|m| m != method) {
                continue;
            }
            let method_file = &ctx.files[owned.owner.file];
            if !span_fits(owned.decl.def_line, owned.decl.sig_end_line) {
                push_exclusion(
                    &mut ctx.exclusions,
                    &mut ctx.seen_exclusions,
                    method,
                    &path,
                    REASON_HANDLER_SPAN_CAP,
                );
                continue;
            }
            let handler_citation = build_citation(
                &method_file.lines,
                &method_file.rel,
                owned.decl.def_line,
                owned.decl.sig_end_line,
            );
            // For `@routes.view` (and same-file `add_view`/`web.view` close to
            // the handler), include the handler signature line so the anchor
            // gate verifies `def <method>(` inside the class block.
            let context_end = if owned.owner.file == emission.file_idx {
                let candidate = owned.decl.sig_end_line.max(emission.decl_end);
                span_fits(emission.decl_start, candidate)
                    .then_some(candidate)
                    .or(emission.context_end)
            } else {
                emission.context_end
            };
            let op_citation = match select_aiohttp_operation_citation(
                &file.lines,
                &file.rel,
                emission.decl_start,
                emission.decl_end,
                context_end,
                method,
                &path,
            ) {
                Ok(citation) => citation,
                Err(reason) => {
                    push_exclusion(
                        &mut ctx.exclusions,
                        &mut ctx.seen_exclusions,
                        method,
                        &path,
                        reason,
                    );
                    continue;
                }
            };
            let key = route_key(method, &path);
            if ctx.seen_routes.insert(key) {
                let mut route = AdapterRoute::new(
                    method,
                    &path,
                    Transport::Http,
                    op_citation,
                    handler_citation,
                )
                .with_path_constraints(template.constraints.clone())
                .with_schema_seeds(
                    owned.decl.schema_seeds.iter().cloned(),
                    owned.decl.schema_seed_unknown,
                );
                if let Some(name) = &emission.view_name {
                    route = route.with_view_name(name.clone());
                }
                ctx.routes.push(route);
            }
        }
        return;
    }

    if matches!(emission.target, RouteTarget::View) {
        push_exclusion(
            &mut ctx.exclusions,
            &mut ctx.seen_exclusions,
            Method::Get,
            &path,
            REASON_OPERATION_ANCHOR,
        );
        return;
    }

    let methods: Vec<Method> = match emission.target {
        RouteTarget::Method(Some(method)) => vec![method],
        RouteTarget::Method(None) => METHOD_ORDER.to_vec(),
        RouteTarget::View => unreachable!(),
    };
    let handler_func = emission.inline_handler.or_else(|| {
        emission.handler_name.as_deref().and_then(|name| {
            let candidates = ctx.functions.get(name)?;
            candidates
                .iter()
                .find(|func| func.file == emission.file_idx)
                .or_else(|| candidates.first())
        })
    });
    let (handler_citation, schema_seeds, schema_seed_unknown, handler_fits) =
        if let Some(func) = handler_func {
            let func_file = &ctx.files[func.file];
            (
                build_citation(
                    &func_file.lines,
                    &func_file.rel,
                    func.def_line,
                    func.sig_end_line,
                ),
                func.schema_seeds.clone(),
                func.schema_seed_unknown,
                span_fits(func.def_line, func.sig_end_line),
            )
        } else {
            (
                build_citation(
                    &file.lines,
                    &file.rel,
                    emission.decl_start,
                    emission.decl_end,
                ),
                Vec::new(),
                true,
                span_fits(emission.decl_start, emission.decl_end),
            )
        };

    for method in methods {
        if !handler_fits {
            push_exclusion(
                &mut ctx.exclusions,
                &mut ctx.seen_exclusions,
                method,
                &path,
                REASON_HANDLER_SPAN_CAP,
            );
            continue;
        }
        let op_citation = match select_aiohttp_operation_citation(
            &file.lines,
            &file.rel,
            emission.decl_start,
            emission.decl_end,
            emission.context_end,
            method,
            &path,
        ) {
            Ok(citation) => citation,
            Err(reason) => {
                push_exclusion(
                    &mut ctx.exclusions,
                    &mut ctx.seen_exclusions,
                    method,
                    &path,
                    reason,
                );
                continue;
            }
        };
        let key = route_key(method, &path);
        if ctx.seen_routes.insert(key) {
            let mut route = AdapterRoute::new(
                method,
                &path,
                Transport::Http,
                op_citation,
                handler_citation.clone(),
            )
            .with_path_constraints(template.constraints.clone())
            .with_schema_seeds(schema_seeds.iter().cloned(), schema_seed_unknown);
            if let Some(name) = &emission.view_name {
                route = route.with_view_name(name.clone());
            }
            ctx.routes.push(route);
        }
    }
}
