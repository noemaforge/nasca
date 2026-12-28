//! `RouterBuilder` and `@derive(http.Api)` route discovery.

use super::*;

pub(super) struct RawRoute {
    pub(super) file_idx: usize,
    pub(super) method: Method,
    pub(super) path: String,
    pub(super) operation_citation: Citation,
    pub(super) handler_target: HandlerTarget,
    pub(super) path_constraints: BTreeMap<String, String>,
}

pub(super) enum HandlerTarget {
    EnumVariant {
        enum_name: String,
        variant: String,
    },
    FunctionName {
        name: String,
    },
    ServiceMethod {
        service: String,
        method_name: String,
        fallback: Citation,
    },
    Inline {
        start: usize,
        end: usize,
    },
}

pub(super) fn scan_router_builder_routes(
    files: &[ParsedFile],
    file_idx: usize,
    fns: &[FnDecl],
    consts: &ConstIndex,
) -> (Vec<RawRoute>, Vec<AdapterExclusion>) {
    let file = &files[file_idx];
    let code = &file.code;
    let mut routes = Vec::new();
    let mut exclusions = Vec::new();

    for decl in fns.iter().filter(|d| d.file_idx == file_idx) {
        let (Some(body_open), Some(body_close)) = (decl.body_open, decl.body_close) else {
            continue;
        };
        let receivers = collect_router_receivers(
            &code[decl.sig_start..decl.sig_end],
            &code[body_open + 1..body_close],
        );
        if receivers.is_empty() {
            continue;
        }
        for recv in &receivers {
            for method_call in [".add_with_plan", ".add"] {
                let needle = format!("{recv}{method_call}");
                let mut offset = body_open + 1;
                while offset < body_close
                    && let Some(rel) = code[offset..body_close].find(&needle)
                {
                    let call_start = offset + rel;
                    let after_call = call_start + needle.len();
                    if !is_word_boundary_before(code, call_start) {
                        offset = call_start + 1;
                        continue;
                    }
                    let open_paren = skip_ws(code, after_call);
                    if code.as_bytes().get(open_paren) != Some(&b'(') {
                        offset = after_call;
                        continue;
                    }
                    let Some(close_paren) = find_matching(code, open_paren, b'(', b')') else {
                        offset = open_paren + 1;
                        continue;
                    };
                    let args = split_top_level_offsets(
                        &code[open_paren + 1..close_paren],
                        open_paren + 1,
                        b',',
                    );
                    if args.len() < 2 {
                        offset = close_paren + 1;
                        continue;
                    }
                    let method_raw = code[args[0].0..args[0].1].trim();
                    let Some(method) = parse_blood_method(method_raw) else {
                        offset = close_paren + 1;
                        continue;
                    };
                    let path_expr = file.scanned[args[1].0..args[1].1].trim();
                    let path = match resolve_path_expr(files, consts, file_idx, path_expr) {
                        PathResolution::Ok(path) => path,
                        PathResolution::Dynamic => {
                            exclusions.push(AdapterExclusion::new(
                                method,
                                DYNAMIC_PATH,
                                REASON_DYNAMIC_URL,
                            ));
                            offset = close_paren + 1;
                            continue;
                        }
                        PathResolution::Invalid => {
                            exclusions.push(AdapterExclusion::new(
                                method,
                                INVALID_PATH,
                                REASON_INVALID_URL,
                            ));
                            offset = close_paren + 1;
                            continue;
                        }
                    };
                    let template = normalize_path_template(&path);
                    if !template.is_expressible() {
                        exclusions.push(AdapterExclusion::new(
                            method,
                            &path,
                            REASON_UNSUPPORTED_PATH_TEMPLATE,
                        ));
                        offset = close_paren + 1;
                        continue;
                    }
                    let call_start_line = file.line_index(call_start);
                    let call_end_line = file.line_index(close_paren);
                    let Some(operation_citation) = select_operation_citation(
                        file,
                        call_start_line,
                        call_end_line,
                        method,
                        &path,
                    ) else {
                        exclusions.push(AdapterExclusion::new(
                            method,
                            &path,
                            REASON_OPERATION_SPAN_CAP,
                        ));
                        offset = close_paren + 1;
                        continue;
                    };

                    let handler_target = if let Some((h_start, h_end)) = args.get(2).copied() {
                        parse_router_handler_arg(code, h_start, h_end)
                    } else {
                        HandlerTarget::Inline {
                            start: call_start,
                            end: close_paren + 1,
                        }
                    };

                    routes.push(RawRoute {
                        file_idx,
                        method,
                        path,
                        operation_citation,
                        handler_target,
                        path_constraints: template.constraints,
                    });
                    offset = close_paren + 1;
                }
            }
        }
    }

    (routes, exclusions)
}

pub(super) fn collect_router_receivers(sig: &str, body: &str) -> BTreeSet<String> {
    let mut receivers = BTreeSet::new();
    // Parameters typed `http.RouterBuilder` or `RouterBuilder` (including `mut b: http.RouterBuilder`).
    if let Some(open) = sig.find('(')
        && let Some(close) = find_matching(sig, open, b'(', b')')
    {
        for param in split_top_level(&sig[open + 1..close], b',') {
            let Some((lhs, rhs)) = param.split_once(':') else {
                continue;
            };
            let ty = rhs.trim();
            if ty == "http.RouterBuilder" || ty == "RouterBuilder" {
                let name = lhs.split_whitespace().last().unwrap_or("").trim();
                if is_valid_type_name(name) {
                    receivers.insert(name.to_owned());
                }
            }
        }
    }
    // Local bindings `let [mut] r = [http.]RouterBuilder.new()` or `let [mut] r: [http.]RouterBuilder = ...`.
    let mut offset = 0usize;
    while let Some(rel) = body[offset..].find("let") {
        let start = offset + rel;
        let end = start + "let".len();
        if is_word_boundary_before(body, start) && is_word_boundary_after(body, end) {
            let line_end = body[end..].find('\n').map_or(body.len(), |p| end + p);
            let rest = body[end..line_end].trim();
            let rest = rest.strip_prefix("mut ").unwrap_or(rest).trim();
            if let Some((name, after_name)) = read_ident(rest, 0) {
                let after = rest[after_name..].trim();
                let typed = after.starts_with(": http.RouterBuilder")
                    || after.starts_with(": RouterBuilder");
                let created = after.contains("RouterBuilder.new()");
                if typed || created {
                    receivers.insert(name.to_owned());
                }
            }
        }
        offset = start + 1;
    }
    receivers
}

pub(super) fn parse_blood_method(raw: &str) -> Option<Method> {
    match raw {
        ".Get" | "Method.Get" | "http.Method.Get" => Some(Method::Get),
        ".Post" | "Method.Post" | "http.Method.Post" => Some(Method::Post),
        ".Put" | "Method.Put" | "http.Method.Put" => Some(Method::Put),
        ".Patch" | "Method.Patch" | "http.Method.Patch" => Some(Method::Patch),
        ".Delete" | "Method.Delete" | "http.Method.Delete" => Some(Method::Delete),
        ".Head" | "Method.Head" | "http.Method.Head" => Some(Method::Head),
        ".Options" | "Method.Options" | "http.Method.Options" => Some(Method::Options),
        _ => None,
    }
}

pub(super) fn parse_router_handler_arg(code: &str, start: usize, end: usize) -> HandlerTarget {
    let trimmed = code[start..end].trim();
    if let Some((path, after_path)) = read_dotted_path(trimmed, 0) {
        let parts: Vec<&str> = path.split('.').collect();
        if parts.len() >= 2 && (parts.contains(&"index") || after_path == trimmed.len()) {
            let enum_name = parts[0];
            let variant = parts[1];
            if parts.len() >= 3 && parts[2] == "index"
                || parts.len() == 2 && variant.starts_with(|c: char| c.is_ascii_uppercase())
            {
                return HandlerTarget::EnumVariant {
                    enum_name: enum_name.to_owned(),
                    variant: variant.to_owned(),
                };
            }
        }
        if after_path == trimmed.len() {
            let name = path.rsplit('.').next().unwrap_or(&path).to_owned();
            return HandlerTarget::FunctionName { name };
        }
    }
    HandlerTarget::Inline { start, end }
}

pub(super) fn scan_http_api_routes(
    files: &[ParsedFile],
    file_idx: usize,
    consts: &ConstIndex,
) -> (Vec<RawRoute>, Vec<AdapterExclusion>) {
    let file = &files[file_idx];
    let code = &file.code;
    let bytes = code.as_bytes();
    let mut routes = Vec::new();
    let mut exclusions = Vec::new();

    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find("@derive") {
        let derive_start = offset + rel;
        let after_kw = derive_start + "@derive".len();
        if !is_word_boundary_after(code, after_kw) {
            offset = derive_start + 1;
            continue;
        }
        let open_paren = skip_ws(code, after_kw);
        if bytes.get(open_paren) != Some(&b'(') {
            offset = derive_start + 1;
            continue;
        }
        let Some(close_paren) = find_matching(code, open_paren, b'(', b')') else {
            offset = derive_start + 1;
            continue;
        };
        let args = &code[open_paren + 1..close_paren];
        let is_http_api = split_top_level(args, b',')
            .iter()
            .any(|item| item.trim() == "http.Api");
        if !is_http_api {
            offset = close_paren + 1;
            continue;
        }
        let mut pos = close_paren + 1;
        loop {
            pos = skip_ws(code, pos);
            if bytes.get(pos) == Some(&b'@')
                && let Some(after_attr) = skip_attribute(code, pos)
            {
                pos = after_attr;
                continue;
            }
            break;
        }
        pos = skip_visibility(code, pos);
        let Some((kw, after_service)) = read_ident(code, pos) else {
            offset = close_paren + 1;
            continue;
        };
        if kw != "service" {
            offset = close_paren + 1;
            continue;
        }
        let name_start = skip_ws(code, after_service);
        let Some((service_name, after_name)) = read_ident(code, name_start) else {
            offset = after_service;
            continue;
        };
        let brace_open = skip_ws(code, after_name);
        if bytes.get(brace_open) != Some(&b'{') {
            offset = after_name;
            continue;
        }
        let Some(brace_close) = find_matching(code, brace_open, b'{', b'}') else {
            offset = brace_open + 1;
            continue;
        };

        parse_http_api_service(
            files,
            consts,
            file_idx,
            service_name,
            brace_open + 1,
            brace_close,
            &mut routes,
            &mut exclusions,
        );
        offset = brace_close + 1;
    }

    (routes, exclusions)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn parse_http_api_service(
    files: &[ParsedFile],
    consts: &ConstIndex,
    file_idx: usize,
    service_name: &str,
    body_start: usize,
    body_end: usize,
    routes: &mut Vec<RawRoute>,
    exclusions: &mut Vec<AdapterExclusion>,
) {
    let file = &files[file_idx];
    let code = &file.code;
    let bytes = code.as_bytes();
    let mut pos = body_start;
    let mut pending: Option<(Method, String, usize, usize)> = None;

    while pos < body_end {
        pos = skip_ws(code, pos);
        if pos >= body_end {
            break;
        }
        if bytes[pos] == b'@' {
            let attr_start = pos;
            if let Some((attr_path, after_path)) = read_dotted_path(code, pos + 1) {
                let after_ws = skip_ws(code, after_path);
                let attr_end = if bytes.get(after_ws) == Some(&b'(') {
                    if let Some(close) = find_matching(code, after_ws, b'(', b')') {
                        if let Some(method) = parse_http_api_attr(&attr_path) {
                            let path_expr = extract_attr_path_arg(file, after_ws + 1, close);
                            match path_expr {
                                Some(expr) => {
                                    match resolve_path_expr(files, consts, file_idx, &expr) {
                                        PathResolution::Ok(path) => {
                                            pending = Some((method, path, attr_start, close));
                                        }
                                        PathResolution::Dynamic => {
                                            exclusions.push(AdapterExclusion::new(
                                                method,
                                                DYNAMIC_PATH,
                                                REASON_DYNAMIC_URL,
                                            ));
                                            pending = None;
                                        }
                                        PathResolution::Invalid => {
                                            exclusions.push(AdapterExclusion::new(
                                                method,
                                                INVALID_PATH,
                                                REASON_INVALID_URL,
                                            ));
                                            pending = None;
                                        }
                                    }
                                }
                                None => {
                                    exclusions.push(AdapterExclusion::new(
                                        method,
                                        DYNAMIC_PATH,
                                        REASON_DYNAMIC_URL,
                                    ));
                                    pending = None;
                                }
                            }
                        }
                        close + 1
                    } else {
                        break;
                    }
                } else {
                    after_path
                };
                pos = attr_end;
                continue;
            }
            pos += 1;
            continue;
        }

        if let Some((word, after_word)) = read_ident(code, pos) {
            if matches!(word, "pub" | "priv") {
                pos = after_word;
                continue;
            }
            if word == "fn"
                && let Some((method, path, attr_start, attr_end)) = pending.take()
            {
                let name_start = skip_ws(code, after_word);
                let Some((method_name, after_name)) = read_ident(code, name_start) else {
                    pos = after_word;
                    continue;
                };
                let template = normalize_path_template(&path);
                if !template.is_expressible() {
                    exclusions.push(AdapterExclusion::new(
                        method,
                        &path,
                        REASON_UNSUPPORTED_PATH_TEMPLATE,
                    ));
                    pos = after_name;
                    continue;
                }
                let op_start_line = file.line_index(attr_start);
                let op_end_line = file.line_index(attr_end);
                let Some(operation_citation) =
                    select_operation_citation(file, op_start_line, op_end_line, method, &path)
                else {
                    exclusions.push(AdapterExclusion::new(
                        method,
                        &path,
                        REASON_OPERATION_SPAN_CAP,
                    ));
                    pos = after_name;
                    continue;
                };
                let line_end = code[pos..]
                    .find('\n')
                    .map_or(body_end, |p| (pos + p).min(body_end));
                let fallback = file.citation(
                    file.line_index(pos),
                    file.line_index(line_end.saturating_sub(1).max(pos)),
                );
                routes.push(RawRoute {
                    file_idx,
                    method,
                    path,
                    operation_citation,
                    handler_target: HandlerTarget::ServiceMethod {
                        service: service_name.to_owned(),
                        method_name: method_name.to_owned(),
                        fallback,
                    },
                    path_constraints: template.constraints,
                });
                pos = line_end;
                continue;
            }
            pos = after_word;
            continue;
        }
        pos += 1;
    }
}

pub(super) fn parse_http_api_attr(attr: &str) -> Option<Method> {
    match attr {
        "http.get" => Some(Method::Get),
        "http.post" => Some(Method::Post),
        "http.put" => Some(Method::Put),
        "http.patch" => Some(Method::Patch),
        "http.delete" => Some(Method::Delete),
        "http.head" => Some(Method::Head),
        "http.options" => Some(Method::Options),
        _ => None,
    }
}

pub(super) fn extract_attr_path_arg(file: &ParsedFile, start: usize, end: usize) -> Option<String> {
    let code = &file.code;
    for (part_start, part_end) in split_top_level_offsets(&code[start..end], start, b',') {
        let s = skip_ws(code, part_start);
        let e = skip_ws_back(code, part_end);
        if s >= e {
            continue;
        }
        let Some((key, after_key)) = read_ident(code, s) else {
            continue;
        };
        if key != "path" {
            continue;
        }
        let sep = skip_ws(code, after_key);
        if matches!(code.as_bytes().get(sep), Some(b':' | b'=')) {
            let val_start = skip_ws(code, sep + 1);
            let expr = file.scanned[val_start..e].trim();
            if !expr.is_empty() {
                return Some(expr.to_owned());
            }
        }
    }
    None
}

pub(super) enum PathResolution {
    Ok(String),
    Dynamic,
    Invalid,
}

pub(super) fn resolve_path_expr(
    files: &[ParsedFile],
    consts: &ConstIndex,
    file_idx: usize,
    expr: &str,
) -> PathResolution {
    let Some(path) = consts.resolve_expr(files, file_idx, expr) else {
        return PathResolution::Dynamic;
    };
    if is_valid_route_path(&path) {
        PathResolution::Ok(path)
    } else {
        PathResolution::Invalid
    }
}

pub(super) fn select_operation_citation(
    file: &ParsedFile,
    call_start_line: usize,
    call_end_line: usize,
    method: Method,
    path: &str,
) -> Option<Citation> {
    if call_end_line.saturating_sub(call_start_line) > MAX_SPAN_LINE_DIFF as usize {
        return None;
    }
    let snippet = file.snippet(call_start_line, call_end_line);
    let stripped = strip_comments_in(&snippet, AnchorLanguage::Other(Family::Blood));
    if operation_anchor_matches_in(
        &stripped,
        method.as_str(),
        path,
        AnchorLanguage::Other(Family::Blood),
    ) {
        return Some(file.citation(call_start_line, call_end_line));
    }
    None
}
