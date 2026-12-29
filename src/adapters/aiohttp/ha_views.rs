//! Home Assistant `HomeAssistantView` / `HomeAssistantWebSocket` view-class
//! discovery layered on top of the shared `aiohttp` helpers.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use crate::adapters::{
    AdapterDiscovery, AdapterError, AdapterExclusion, AdapterRoute, DiscoverOptions, GlobPattern,
    SecurityHint, path_template::normalize_path_template, route_key,
};
use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::is_valid_route_path;
use crate::io::citation_reader::{python_module_name, resolve_python_const_maps_for_repo};

use super::annotations::{
    augment_handler_schema_seeds, parse_handler_annotations, python_framework_import_aliases,
};
use super::citations::{
    DYNAMIC_PATH, REASON_DYNAMIC_URL, REASON_HANDLER_SPAN_CAP, REASON_INVALID_URL,
    REASON_MISSING_METHODS, REASON_MISSING_URL, REASON_OPERATION_ANCHOR,
    REASON_UNSUPPORTED_PATH_TEMPLATE, UNKNOWN_PATH, build_citation, operation_exclusion_reason,
    push_exclusion, select_operation_citation, span_fits,
};
use super::consts::{ExtraUrlDecl, PyConstMap, UrlValue, parse_extra_urls, parse_url_value};
use super::detect::collect_py_files;
use super::lexer::{
    METHOD_ORDER, MaskedLine, find_assignment_eq, find_colon_after, find_matching_bracket,
    find_statement_colon, is_ident_byte, keyword_rest, leading_ident, mask_source, method_for_name,
    parse_literal_after, scan_ident_end, skip_ws,
};
use super::schemas::{collect_schema_drafts, discover_schemas};

/// Base classes (last dotted component) that make a class a Home Assistant
/// view.
pub(crate) const HA_VIEW_BASES: &[&str] = &[
    "HomeAssistantView",
    "HomeAssistantWebSocketView",
    "HomeAssistantWebSocket",
];

/// Base classes (last dotted component) that mark a websocket view.
const HA_WEBSOCKET_BASES: &[&str] = &["HomeAssistantWebSocketView", "HomeAssistantWebSocket"];

/// Bound on base-chain recursion (Python hierarchies are shallow; this keeps
/// a pathological repository from exhausting the stack).
const MAX_BASE_CHAIN_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MethodDecl {
    pub(crate) method: Method,
    pub(crate) def_line: usize,
    pub(crate) sig_end_line: usize,
    /// `websocket` handler (mapped to `GET`).
    pub(crate) is_websocket_handler: bool,
    /// Named schema types seeded from handler annotations (issue #90).
    pub(crate) schema_seeds: Vec<String>,
    /// True when the handler has no determinable annotations; reachable-only
    /// schema selection then fails open to all schemas.
    pub(crate) schema_seed_unknown: bool,
    /// First line after the handler body (exclusive), used to follow payload
    /// return annotations from calls inside the handler body.
    pub(crate) body_end_line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClassDecl {
    pub(crate) name: String,
    pub(crate) bases: Vec<String>,
    pub(crate) header_line: usize,
    pub(crate) url: UrlValue,
    /// True when `url` was folded from a module constant or concatenation.
    pub(crate) url_folded: bool,
    pub(crate) extra_urls: Option<ExtraUrlDecl>,
    /// `None` when undeclared (inherit from a base, then default `True`).
    pub(crate) requires_auth: Option<bool>,
    pub(crate) name_attr: Option<String>,
    pub(crate) methods: Vec<MethodDecl>,
}

pub(crate) struct ParsedFile {
    pub(crate) rel: String,
    pub(crate) lines: Vec<String>,
    pub(crate) masked: Vec<MaskedLine>,
    pub(crate) classes: Vec<ClassDecl>,
    pub(crate) framework_imports: HashMap<String, String>,
}

enum ClassAttr {
    Url(UrlValue, bool),
    ExtraUrls(ExtraUrlDecl),
    RequiresAuth(Option<bool>),
    Name(Option<String>),
}

#[cfg(test)]
pub(crate) fn parse_file(rel: &str, source: &str) -> ParsedFile {
    let consts = super::consts::single_file_consts(rel, source);
    parse_file_with_consts(rel, source, &consts)
}

pub(crate) fn parse_file_with_consts(rel: &str, source: &str, consts: &PyConstMap) -> ParsedFile {
    let lines: Vec<String> = source.lines().map(str::to_owned).collect();
    let masked = mask_source(source);
    let framework_imports = python_framework_import_aliases(rel, source);
    let mut classes = Vec::new();
    let mut i = 0usize;
    while i < masked.len() {
        if !masked[i].statement {
            i += 1;
            continue;
        }
        let trimmed = masked[i].text.trim_start();
        let Some(rest) = keyword_rest(trimmed, "class") else {
            i += 1;
            continue;
        };
        let class_indent = masked[i].indent;
        let name = leading_ident(rest.trim_start());
        if name.is_empty() {
            i += 1;
            continue;
        }
        let keyword_col = masked[i].text.find("class").unwrap_or(0) + "class".len();
        let Some(header_end) = find_statement_colon(&masked, i, keyword_col) else {
            i += 1;
            continue;
        };
        let bases = parse_bases(&masked, i, keyword_col, header_end);

        let body_start = header_end + 1;
        let body_indent = masked[body_start..]
            .iter()
            .position(|line| line.statement && line.indent > class_indent)
            .map(|offset| masked[body_start + offset].indent);
        let Some(body_indent) = body_indent else {
            i = header_end + 1;
            continue;
        };
        let body_end = masked[body_start..]
            .iter()
            .position(|line| line.statement && line.indent <= class_indent)
            .map_or(masked.len(), |offset| body_start + offset);

        let mut class = ClassDecl {
            name: name.to_owned(),
            bases,
            header_line: i,
            url: UrlValue::Missing,
            url_folded: false,
            extra_urls: None,
            requires_auth: None,
            name_attr: None,
            methods: Vec::new(),
        };

        // Scans are bounded to the class body so a malformed declaration can
        // never latch onto a bracket in a later class.
        let bounded = &masked[..body_end];
        for (line_idx, masked_line) in masked.iter().enumerate().take(body_end).skip(body_start) {
            if !masked_line.statement || masked_line.indent != body_indent {
                continue;
            }
            if let Some(method) = parse_method(bounded, &lines, line_idx, &framework_imports) {
                // Signature continuation lines are not statements, so the
                // loop skips them on its own.
                class.methods.push(method);
                continue;
            }
            match parse_attribute(bounded, &lines, line_idx, consts) {
                Some(ClassAttr::Url(value, folded)) => {
                    class.url = value;
                    class.url_folded = folded;
                }
                Some(ClassAttr::ExtraUrls(value)) => class.extra_urls = Some(value),
                Some(ClassAttr::RequiresAuth(value)) => class.requires_auth = value,
                Some(ClassAttr::Name(value)) => class.name_attr = value,
                None => {}
            }
        }
        classes.push(class);
        i = header_end + 1;
    }
    ParsedFile {
        rel: rel.to_owned(),
        lines,
        masked,
        classes,
        framework_imports,
    }
}

/// Parse the base-class names of a class header into their last dotted
/// component (`views.HomeAssistantView` -> `HomeAssistantView`).
fn parse_bases(
    masked: &[MaskedLine],
    start_line: usize,
    start_col: usize,
    end_line: usize,
) -> Vec<String> {
    let mut open = None;
    'find: for (line_idx, line) in masked
        .iter()
        .enumerate()
        .take(end_line + 1)
        .skip(start_line)
    {
        let bytes = line.text.as_bytes();
        let from = if line_idx == start_line { start_col } else { 0 };
        for (col, &byte) in bytes.iter().enumerate().skip(from) {
            if byte == b'(' {
                open = Some((line_idx, col));
                break 'find;
            }
        }
    }
    let Some((open_line, open_col)) = open else {
        return Vec::new();
    };
    let mut bases = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    for (line_idx, line) in masked.iter().enumerate().take(end_line + 1).skip(open_line) {
        let bytes = line.text.as_bytes();
        let from = if line_idx == open_line { open_col } else { 0 };
        for &byte in bytes.iter().skip(from) {
            match byte {
                b'(' | b'[' | b'{' => {
                    depth += 1;
                    if depth > 1 {
                        current.push(byte as char);
                    }
                }
                b')' | b']' | b'}' => {
                    if depth == 1 && byte == b')' {
                        push_base(&mut bases, &mut current);
                        return bases;
                    }
                    depth = depth.saturating_sub(1);
                    if depth >= 1 {
                        current.push(byte as char);
                    }
                }
                b',' if depth == 1 => push_base(&mut bases, &mut current),
                _ if depth >= 1 => current.push(byte as char),
                _ => {}
            }
        }
        if depth >= 1 && line_idx < end_line {
            current.push(' ');
        }
    }
    bases
}

fn push_base(bases: &mut Vec<String>, current: &mut String) {
    let text = current.trim();
    if !text.is_empty() && !text.contains('=') {
        let last = text.rsplit('.').next().unwrap_or(text).trim();
        let last = last.split('[').next().unwrap_or(last).trim();
        if !last.is_empty() {
            bases.push(last.to_owned());
        }
    }
    current.clear();
}

fn parse_method(
    masked: &[MaskedLine],
    lines: &[String],
    line_idx: usize,
    framework_imports: &HashMap<String, String>,
) -> Option<MethodDecl> {
    let text = &masked[line_idx].text;
    let trimmed = text.trim_start();
    // `def name(` or `async def name(` at this statement's indent.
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
    let close = find_matching_bracket(masked, line_idx, open_col, b'(', b')')?;
    let sig_end_line = find_colon_after(masked, close)?;

    let (method, is_websocket_handler) = match method_for_name(name) {
        Some(method) => (method, false),
        None if name == "websocket" => (Method::Get, true),
        None => return None,
    };
    let (schema_seeds, schema_seed_unknown) = parse_handler_annotations(
        masked,
        lines,
        line_idx,
        open_col,
        close,
        sig_end_line,
        framework_imports,
    );
    let def_indent = masked[line_idx].indent;
    let body_end_line = masked[sig_end_line + 1..]
        .iter()
        .position(|line| line.statement && line.indent <= def_indent)
        .map_or(masked.len(), |offset| sig_end_line + 1 + offset);
    Some(MethodDecl {
        method,
        def_line: line_idx,
        sig_end_line,
        is_websocket_handler,
        schema_seeds,
        schema_seed_unknown,
        body_end_line,
    })
}

fn parse_attribute(
    masked: &[MaskedLine],
    lines: &[String],
    line_idx: usize,
    consts: &PyConstMap,
) -> Option<ClassAttr> {
    let text = &masked[line_idx].text;
    let trimmed = text.trim_start();
    let ident = leading_ident(trimmed);
    match ident {
        "url" | "extra_urls" | "requires_auth" | "name" => {}
        _ => return None,
    }
    let ident_start = text.len() - trimmed.len();
    let ident_end = ident_start + ident.len();
    let eq = find_assignment_eq(text, ident_end)?;
    match ident {
        "url" => {
            let (value, folded) = parse_url_value(masked, lines, line_idx, eq, consts);
            Some(ClassAttr::Url(value, folded))
        }
        "name" => match parse_literal_after(&lines[line_idx], eq + 1) {
            super::lexer::LiteralValue::Static(value) => Some(ClassAttr::Name(Some(value))),
            super::lexer::LiteralValue::Dynamic => Some(ClassAttr::Name(None)),
        },
        "requires_auth" => {
            let value = text[eq + 1..].trim();
            Some(ClassAttr::RequiresAuth(match value {
                "True" => Some(true),
                "False" => Some(false),
                _ => None,
            }))
        }
        "extra_urls" => Some(ClassAttr::ExtraUrls(parse_extra_urls(
            masked, lines, line_idx, eq,
        ))),
        _ => None,
    }
}

pub(crate) fn is_ha_view_base(base: &str) -> bool {
    HA_VIEW_BASES.contains(&base)
}

/// Stable identity of one parsed class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ClassId {
    pub(crate) file: usize,
    pub(crate) class: usize,
}

/// One method declaration together with the class that declared it (base
/// methods are inherited by subclasses).
#[derive(Debug, Clone)]
pub(crate) struct OwnedMethod {
    pub(crate) decl: MethodDecl,
    pub(crate) owner: ClassId,
}

/// One class with base-chain inheritance resolved.
pub(crate) struct ResolvedView {
    pub(crate) is_view: bool,
    pub(crate) class_name: String,
    pub(crate) url: UrlValue,
    pub(crate) url_folded: bool,
    pub(crate) url_owner: ClassId,
    pub(crate) extra_urls: Option<ExtraUrlDecl>,
    pub(crate) extra_owner: ClassId,
    pub(crate) requires_auth: bool,
    pub(crate) name_attr: Option<String>,
    pub(crate) methods: Vec<OwnedMethod>,
    pub(crate) websocket_class: bool,
}

/// Class names indexed across every parsed file, in deterministic file order.
pub(crate) type ClassIndex = HashMap<String, Vec<ClassId>>;

pub(crate) fn class_index(files: &[ParsedFile]) -> ClassIndex {
    let mut index: ClassIndex = HashMap::new();
    for (file_idx, file) in files.iter().enumerate() {
        for (class_idx, class) in file.classes.iter().enumerate() {
            index.entry(class.name.clone()).or_default().push(ClassId {
                file: file_idx,
                class: class_idx,
            });
        }
    }
    index
}

/// Resolve a base name: prefer a class in the same file, then the first class
/// in deterministic file order.
pub(crate) fn lookup_class(index: &ClassIndex, from_file: usize, name: &str) -> Option<ClassId> {
    let candidates = index.get(name)?;
    candidates
        .iter()
        .find(|id| id.file == from_file)
        .copied()
        .or_else(|| candidates.first().copied())
}

/// Depth-first base chain (`self` first, then bases in declaration order),
/// cycle-safe and duplicate-free.
pub(crate) fn class_chain(files: &[ParsedFile], index: &ClassIndex, id: ClassId) -> Vec<ClassId> {
    fn visit(
        files: &[ParsedFile],
        index: &ClassIndex,
        id: ClassId,
        depth: usize,
        seen: &mut HashSet<ClassId>,
        chain: &mut Vec<ClassId>,
    ) {
        if depth > MAX_BASE_CHAIN_DEPTH || !seen.insert(id) {
            return;
        }
        chain.push(id);
        for base in &files[id.file].classes[id.class].bases {
            if let Some(base_id) = lookup_class(index, id.file, base) {
                visit(files, index, base_id, depth + 1, seen, chain);
            }
        }
    }
    let mut chain = Vec::new();
    visit(files, index, id, 0, &mut HashSet::new(), &mut chain);
    chain
}

/// Resolve every class against the global class index: view membership
/// (including cross-file base chains) and inherited `url`, `extra_urls`,
/// `requires_auth`, methods and websocket-ness when not declared locally.
pub(crate) fn resolve_views(files: &[ParsedFile]) -> Vec<Vec<ResolvedView>> {
    let index = class_index(files);
    let mut resolved = Vec::with_capacity(files.len());
    for (file_idx, file) in files.iter().enumerate() {
        let mut per_file = Vec::with_capacity(file.classes.len());
        for class_idx in 0..file.classes.len() {
            let id = ClassId {
                file: file_idx,
                class: class_idx,
            };
            let chain = class_chain(files, &index, id);
            let is_view = chain.iter().any(|owner| {
                files[owner.file].classes[owner.class]
                    .bases
                    .iter()
                    .any(|base| is_ha_view_base(base))
            });

            let mut url = UrlValue::Missing;
            let mut url_folded = false;
            let mut url_owner = id;
            for owner in &chain {
                let class = &files[owner.file].classes[owner.class];
                if class.url != UrlValue::Missing {
                    url = class.url.clone();
                    url_folded = class.url_folded;
                    url_owner = *owner;
                    break;
                }
            }

            let mut extra_urls = None;
            let mut extra_owner = id;
            for owner in &chain {
                if let Some(candidate) = &files[owner.file].classes[owner.class].extra_urls {
                    extra_urls = Some(candidate.clone());
                    extra_owner = *owner;
                    break;
                }
            }

            let requires_auth = chain
                .iter()
                .find_map(|owner| files[owner.file].classes[owner.class].requires_auth)
                .unwrap_or(true);

            let name_attr = chain
                .iter()
                .find_map(|owner| files[owner.file].classes[owner.class].name_attr.clone());

            let mut methods = Vec::new();
            let mut seen_methods = HashSet::new();
            for owner in &chain {
                for decl in &files[owner.file].classes[owner.class].methods {
                    if seen_methods.insert((decl.method, decl.is_websocket_handler)) {
                        methods.push(OwnedMethod {
                            decl: decl.clone(),
                            owner: *owner,
                        });
                    }
                }
            }

            let websocket_class = chain.iter().any(|owner| {
                files[owner.file].classes[owner.class]
                    .bases
                    .iter()
                    .any(|base| HA_WEBSOCKET_BASES.contains(&base.as_str()))
            });

            per_file.push(ResolvedView {
                is_view,
                class_name: files[file_idx].classes[class_idx].name.clone(),
                url,
                url_folded,
                url_owner,
                extra_urls,
                extra_owner,
                requires_auth,
                name_attr,
                methods,
                websocket_class,
            });
        }
        resolved.push(per_file);
    }
    resolved
}

pub(crate) fn load_parsed_files(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
    adapter_label: &str,
) -> Result<(Vec<ParsedFile>, Vec<AdapterExclusion>), AdapterError> {
    let (files, exclusions) =
        collect_py_files(repo, includes, options.include_tests, adapter_label)?;
    let mut sources = Vec::with_capacity(files.len());
    for (rel, path) in files {
        let source = fs::read_to_string(&path).map_err(|err| {
            AdapterError::new(format!("{adapter_label}: failed to read {rel}: {err}"))
        })?;
        sources.push((rel, source));
    }
    let const_maps = resolve_python_const_maps_for_repo(repo, &sources);
    let mut parsed = Vec::with_capacity(sources.len());
    for ((rel, source), consts) in sources.iter().zip(const_maps.iter()) {
        parsed.push(parse_file_with_consts(rel, source, consts));
    }
    Ok((parsed, exclusions))
}

pub(crate) fn discover_views(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> Result<AdapterDiscovery, AdapterError> {
    let (mut parsed, mut exclusions) = load_parsed_files(repo, includes, options, "python-ha")?;
    let schema_names: HashSet<String> = collect_schema_drafts(&parsed)
        .into_iter()
        .map(|draft| draft.name)
        .collect();
    augment_handler_schema_seeds(&mut parsed, &schema_names);

    let resolved = resolve_views(&parsed);
    let dynamic_url_view_count = resolved
        .iter()
        .flatten()
        .filter(|view| {
            view.is_view
                && matches!(view.url, UrlValue::Dynamic)
                && !ordered_methods(&view.methods).is_empty()
        })
        .count();
    let mut routes = Vec::new();
    let mut seen_routes = HashSet::new();
    let mut seen_exclusions = HashSet::new();
    for (file_idx, views) in resolved.iter().enumerate() {
        for view in views.iter().filter(|view| view.is_view) {
            let dynamic_path = if dynamic_url_view_count > 1 {
                // Same-named views in different files must not collapse into
                // one exclusion row: qualify the class name with its module.
                format!(
                    "{DYNAMIC_PATH}/{}/{}",
                    python_module_name(&parsed[file_idx].rel),
                    view.class_name
                )
            } else {
                DYNAMIC_PATH.to_owned()
            };
            collect_view_routes(
                &parsed,
                view,
                &dynamic_path,
                &mut routes,
                &mut exclusions,
                &mut seen_routes,
                &mut seen_exclusions,
            );
        }
    }
    // A discovered route wins over a route exclusion for the same canonical
    // key; test-code source exclusions are path records, not route keys.
    exclusions.retain(|exclusion| {
        exclusion.is_test_code()
            || !seen_routes.contains(&route_key(exclusion.method, &exclusion.path))
    });

    let schemas = discover_schemas(&parsed);

    Ok(AdapterDiscovery {
        routes,
        schemas,
        exclusions,
        ..AdapterDiscovery::empty()
    })
}

pub(crate) fn ordered_methods(methods: &[OwnedMethod]) -> Vec<&OwnedMethod> {
    let mut out = Vec::new();
    for method in METHOD_ORDER {
        let found = methods
            .iter()
            .find(|owned| owned.decl.method == method && !owned.decl.is_websocket_handler)
            .or_else(|| methods.iter().find(|owned| owned.decl.method == method));
        if let Some(decl) = found {
            out.push(decl);
        }
    }
    out
}

/// Camera proxy endpoints stream binary image payloads; they are ordinary
/// HTTP (never SSE/websocket), identified by their path.
pub(crate) fn is_camera_proxy(path: &str) -> bool {
    path.contains("camera_proxy")
}

fn classify_transport(view: &ResolvedView, method: &MethodDecl, path: &str) -> Transport {
    if is_camera_proxy(path) {
        // Binary image payloads (image/jpeg, image/png, ...) over HTTP.
        return Transport::Http;
    }
    // Base class, path and handler evidence only: never the class name.
    if view.websocket_class || path == "/api/websocket" || method.is_websocket_handler {
        Transport::Websocket
    } else {
        Transport::Http
    }
}

/// One static route path together with its line and the class that declared
/// it (citations must be built from that class's file).
struct PathEntry<'a> {
    path: &'a str,
    line: usize,
    owner: ClassId,
}

fn collect_view_routes(
    files: &[ParsedFile],
    view: &ResolvedView,
    dynamic_path: &str,
    routes: &mut Vec<AdapterRoute>,
    exclusions: &mut Vec<AdapterExclusion>,
    seen_routes: &mut HashSet<RouteKey>,
    seen_exclusions: &mut HashSet<RouteKey>,
) {
    let methods = ordered_methods(&view.methods);
    let mut paths: Vec<PathEntry> = Vec::new();
    if let Some(path) = view.url.static_path() {
        let owner_class = &files[view.url_owner.file].classes[view.url_owner.class];
        paths.push(PathEntry {
            path,
            line: view.url.line().unwrap_or(owner_class.header_line),
            owner: view.url_owner,
        });
    }
    let mut dynamic_extra = false;
    if let Some(extra) = &view.extra_urls {
        for entry in &extra.entries {
            match entry {
                UrlValue::Static { path, line } => paths.push(PathEntry {
                    path,
                    line: *line,
                    owner: view.extra_owner,
                }),
                UrlValue::Dynamic => dynamic_extra = true,
                UrlValue::Missing => {}
            }
        }
    }

    if view.url.static_path().is_none() {
        let reason = match view.url {
            UrlValue::Dynamic => REASON_DYNAMIC_URL,
            UrlValue::Missing | UrlValue::Static { .. } => REASON_MISSING_URL,
        };
        let exclusion_path = if reason == REASON_DYNAMIC_URL {
            dynamic_path
        } else {
            UNKNOWN_PATH
        };
        if methods.is_empty() {
            push_exclusion(
                exclusions,
                seen_exclusions,
                Method::Get,
                exclusion_path,
                reason,
            );
        } else {
            for method in &methods {
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method.decl.method,
                    exclusion_path,
                    reason,
                );
            }
        }
        return;
    }

    if methods.is_empty() {
        for entry in &paths {
            push_exclusion(
                exclusions,
                seen_exclusions,
                Method::Get,
                entry.path,
                REASON_MISSING_METHODS,
            );
        }
        return;
    }

    if dynamic_extra {
        for method in &methods {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method.decl.method,
                DYNAMIC_PATH,
                REASON_DYNAMIC_URL,
            );
        }
    }

    for method in &methods {
        let method_file = &files[method.owner.file];
        let handler_citation = build_citation(
            &method_file.lines,
            &method_file.rel,
            method.decl.def_line,
            method.decl.sig_end_line,
        );
        let handler_fits = span_fits(method.decl.def_line, method.decl.sig_end_line);
        for entry in &paths {
            if !is_valid_route_path(entry.path) {
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method.decl.method,
                    entry.path,
                    REASON_INVALID_URL,
                );
                continue;
            }
            // Wildcard/catch-all aiohttp templates cannot be expressed as an
            // OpenAPI path template; report them instead of inventing a path.
            let template = normalize_path_template(entry.path);
            if !template.is_expressible() {
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method.decl.method,
                    entry.path,
                    REASON_UNSUPPORTED_PATH_TEMPLATE,
                );
                continue;
            }
            if !handler_fits {
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method.decl.method,
                    entry.path,
                    REASON_HANDLER_SPAN_CAP,
                );
                continue;
            }
            if entry.owner != method.owner {
                // Path and handler are declared in different files: no single
                // citation span can anchor both.
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method.decl.method,
                    entry.path,
                    REASON_OPERATION_ANCHOR,
                );
                continue;
            }
            let owner_file = &files[method.owner.file];
            let owner_class = &owner_file.classes[method.owner.class];
            let is_class_url = view.url.static_path() == Some(entry.path)
                && view.url.line() == Some(entry.line)
                && entry.owner == view.url_owner;
            let is_extra_url = view.extra_urls.as_ref().is_some_and(|extra| {
                extra.entries.iter().any(|candidate| {
                    candidate.static_path() == Some(entry.path)
                        && candidate.line() == Some(entry.line)
                })
            }) && entry.owner == view.extra_owner;
            // Multi-method views (and folded constant URLs) are verified
            // against their enclosing class block by the citation reader, so
            // the operation citation may fall back to the handler window;
            // extra_urls entries join that fallback for multi-method views.
            let allow_handler_fallback = (is_class_url && (methods.len() > 1 || view.url_folded))
                || (is_extra_url && methods.len() > 1);
            match select_operation_citation(
                &owner_file.lines,
                &owner_file.rel,
                owner_class,
                &method.decl,
                entry.path,
                entry.line,
                allow_handler_fallback,
            ) {
                Some(operation_citation) => {
                    let key = route_key(method.decl.method, entry.path);
                    if seen_routes.insert(key) {
                        let mut route = AdapterRoute::new(
                            method.decl.method,
                            entry.path,
                            classify_transport(view, &method.decl, entry.path),
                            operation_citation,
                            handler_citation.clone(),
                        )
                        .with_security_hint(SecurityHint {
                            requires_auth: view.requires_auth,
                        });
                        if let Some(name) = &view.name_attr {
                            route = route.with_view_name(name.clone());
                        }
                        route = route
                            .with_path_constraints(template.constraints.clone())
                            .with_schema_seeds(
                                method.decl.schema_seeds.iter().cloned(),
                                method.decl.schema_seed_unknown,
                            );
                        routes.push(route);
                    }
                }
                None => push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method.decl.method,
                    entry.path,
                    operation_exclusion_reason(&method.decl, entry.line),
                ),
            }
        }
    }
}
