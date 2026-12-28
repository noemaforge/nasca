//! Route decorator parsing, response models, and handler signature extraction.

use super::*;

// ---------------------------------------------------------------------------
// Route decorators and handlers
// ---------------------------------------------------------------------------

pub(super) struct PendingDecorator {
    pub(super) decorator_indent: usize,
    pub(super) routes: Vec<DecoratorRoute>,
}

pub(super) type ScannedRoutes = (Vec<RouteDecl>, Vec<AdapterExclusion>);

pub(super) fn scan_route_decorators(masked: &[MaskedLine], lines: &[String]) -> ScannedRoutes {
    let mut out = Vec::new();
    let mut exclusions: Vec<AdapterExclusion> = Vec::new();
    let mut pending: Option<PendingDecorator> = None;
    let mut i = 0usize;
    while i < masked.len() {
        if !masked[i].statement {
            i += 1;
            continue;
        }
        let text = &masked[i].text;
        let trimmed = text.trim_start();
        let indent = masked[i].indent;
        if trimmed.starts_with('@') {
            let end = logical_statement_end(masked, i);
            let (routes, mut route_exclusions) = parse_route_decorator(masked, lines, i, end);
            exclusions.append(&mut route_exclusions);
            if !routes.is_empty() {
                match &mut pending {
                    Some(pending) if pending.decorator_indent == indent => {
                        pending.routes.extend(routes);
                    }
                    _ => {
                        pending = Some(PendingDecorator {
                            decorator_indent: indent,
                            routes,
                        });
                    }
                }
            }
            i = end + 1;
            continue;
        }
        if keyword_rest(trimmed, "def").is_some() || keyword_rest(trimmed, "async").is_some() {
            if let Some(handler) = parse_handler(masked, lines, i)
                && let Some(pending) = pending.take()
                && pending.decorator_indent == indent
            {
                for route in pending.routes {
                    out.push(RouteDecl {
                        route,
                        handler: handler.clone(),
                    });
                }
            }
            i += 1;
            continue;
        }
        // A non-decorator, non-def statement at the decorator's indentation
        // ends the pending group.
        if pending
            .as_ref()
            .is_some_and(|p| p.decorator_indent >= indent)
        {
            pending = None;
        }
        i += 1;
    }
    (out, exclusions)
}

/// Parse one decorator statement into route declarations and parse-level
/// exclusions.
pub(super) fn parse_route_decorator(
    masked: &[MaskedLine],
    lines: &[String],
    start: usize,
    end: usize,
) -> (Vec<DecoratorRoute>, Vec<AdapterExclusion>) {
    let mut exclusions = Vec::new();
    let joined_masked = masked[start..=end]
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let joined_orig = lines[start..=end].join("\n");
    let clean_orig = strip_py_comments_preserve_len(&joined_orig);
    let trimmed_start = joined_masked.trim_start();
    let leading = joined_masked.len() - trimmed_start.len();
    let Some(rest) = trimmed_start.strip_prefix('@') else {
        return (Vec::new(), exclusions);
    };
    let callee_start = leading + 1;
    let Some(open_rel) = find_top_level_byte(rest, b'(') else {
        return (Vec::new(), exclusions);
    };
    let callee = rest[..open_rel].trim();
    if !is_dotted_identifier(callee) {
        return (Vec::new(), exclusions);
    }
    let open = callee_start + open_rel;
    let Some(close) = matching_py_delim(&joined_masked, open, b'(', b')') else {
        return (Vec::new(), exclusions);
    };
    let args_orig = &clean_orig[open + 1..close];
    let args_base = open + 1;
    let mut positional: Vec<(usize, String)> = Vec::new();
    let mut keywords: Vec<(String, String)> = Vec::new();
    for arg in split_top_level_py(args_orig, b',') {
        let offset = args_base + (arg.as_ptr() as usize - args_orig.as_ptr() as usize);
        let arg = arg.trim();
        if arg.is_empty() {
            continue;
        }
        match find_top_level_byte(arg, b'=') {
            Some(eq) => {
                keywords.push((arg[..eq].trim().to_owned(), arg[eq + 1..].trim().to_owned()))
            }
            None => positional.push((offset, arg.to_owned())),
        }
    }
    let path = match positional.first() {
        Some((offset, text)) => parse_path_arg(text, &joined_orig, start, *offset),
        None => match keyword_value(&keywords, "path") {
            Some(text) => {
                let offset = joined_orig.find(text).unwrap_or(0);
                parse_path_arg(text, &joined_orig, start, offset)
            }
            None => PathArg::Missing { line: start },
        },
    };
    let owner = callee
        .rsplit_once('.')
        .map(|(owner, _)| owner)
        .unwrap_or("");
    if owner.is_empty() {
        return (Vec::new(), exclusions);
    }
    let last = last_dotted_component(callee);
    let mut methods: Vec<Method> = Vec::new();
    if let Some(method) = method_for_decorator(last) {
        methods.push(method);
    } else if last == "api_route" {
        if let Some(methods_text) = keyword_value(&keywords, "methods") {
            methods = static_methods_list(methods_text);
        }
        order_methods(&mut methods);
        if methods.is_empty() {
            exclusions.push(AdapterExclusion::new(
                Method::Get,
                declared_known(&path),
                REASON_DYNAMIC_METHODS,
            ));
        }
    } else if last == "websocket" {
        exclusions.push(AdapterExclusion::new(
            Method::Get,
            declared_known(&path),
            REASON_WEBSOCKET_ROUTE,
        ));
        return (Vec::new(), exclusions);
    } else {
        return (Vec::new(), exclusions);
    }
    let response_models = keyword_value(&keywords, "response_model")
        .map(collect_type_refs)
        .unwrap_or_default();
    let response_schema_refs = keyword_value(&keywords, "responses")
        .map(collect_response_models)
        .unwrap_or_default();
    let dependencies = keyword_value(&keywords, "dependencies")
        .map(extract_depends)
        .unwrap_or_default();
    let name = keyword_value(&keywords, "name").map(|text| {
        element_static_value(text)
            .map(|(value, _)| value)
            .unwrap_or_else(|| text.to_owned())
    });
    let include_in_schema = static_bool_arg(&keywords, "include_in_schema");
    let mut routes = Vec::new();
    for method in methods {
        routes.push(DecoratorRoute {
            method,
            decorator_start: start,
            decorator_end: end,
            owner: owner.to_owned(),
            path: path.clone(),
            response_models: response_models.clone(),
            response_schema_refs: response_schema_refs.clone(),
            dependencies: dependencies.clone(),
            name: name.clone(),
            include_in_schema,
        });
    }
    (routes, exclusions)
}

pub(super) fn keyword_value<'a>(keywords: &'a [(String, String)], key: &str) -> Option<&'a str> {
    keywords
        .iter()
        .find(|(candidate, _)| candidate == key)
        .map(|(_, value)| value.as_str())
}

/// Static HTTP methods of an `api_route(methods=[...])` list.
pub(super) fn static_methods_list(text: &str) -> Vec<Method> {
    let trimmed = text.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(trimmed);
    let mut out = Vec::new();
    for entry in inner.split(',') {
        let entry = entry.trim();
        let Some((value, _)) = element_static_value(entry) else {
            continue;
        };
        if let Some((_, method)) = HTTP_METHOD_NAMES
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(&value))
            && !out.contains(method)
        {
            out.push(*method);
        }
    }
    out
}

pub(super) fn parse_path_arg(text: &str, joined: &str, base_line: usize, offset: usize) -> PathArg {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return PathArg::Missing { line: base_line };
    }
    match element_static_value(trimmed) {
        Some((value, first)) => PathArg::Static {
            value,
            line: line_for_joined_offset(base_line, joined, offset + first),
        },
        None => PathArg::Dynamic {
            line: base_line,
            expr: trimmed.to_owned(),
        },
    }
}

/// Every named type referenced by a type expression.
pub(super) fn collect_type_refs(text: &str) -> Vec<String> {
    parse_annotation(text).type_refs
}

/// Model names referenced from a `responses={...}` mapping (`"model": X`).
pub(super) fn collect_response_models(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut search = 0usize;
    while let Some(offset) = text[search..].find("model") {
        let idx = search + offset;
        let end = idx + "model".len();
        if !is_simple_boundary(text, idx, end) {
            search = end;
            continue;
        }
        // The key may be quoted (`{"model": Message}`) or bare
        // (`{model: Message}`): skip one optional closing quote before `:`.
        let mut after = skip_ws(text, end);
        if matches!(text.as_bytes().get(after), Some(b'"' | b'\'')) {
            after = skip_ws(text, after + 1);
        }
        if text.as_bytes().get(after) != Some(&b':') {
            search = end;
            continue;
        }
        let value_start = skip_ws(text, after + 1);
        let value_end = scan_expression_end(text, value_start);
        let value = text[value_start..value_end].trim();
        if !value.is_empty() {
            for name in collect_type_refs(value) {
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        search = value_end;
    }
    out
}

/// End of a value expression: the next top-level `,` or closing bracket.
pub(super) fn scan_expression_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = start;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            b',' if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// Security scheme constructor names referenced by a dependency expression.
pub(super) fn extract_security_schemes(text: &str) -> Vec<String> {
    const SCHEMES: &[&str] = &[
        "HTTPBearer",
        "HTTPBasic",
        "HTTPDigest",
        "APIKeyHeader",
        "APIKeyQuery",
        "APIKeyCookie",
        "OAuth2PasswordBearer",
        "OAuth2AuthorizationCodeBearer",
        "OpenIdConnect",
    ];
    let mut out = Vec::new();
    for scheme in SCHEMES {
        if text.contains(scheme) {
            out.push((*scheme).to_owned());
        }
    }
    out
}

pub(super) fn parse_handler(
    masked: &[MaskedLine],
    lines: &[String],
    line_idx: usize,
) -> Option<HandlerInfo> {
    let text = &masked[line_idx].text;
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
    let sig_end_line = find_statement_colon_pos(masked, close.0, close.1)
        .map(|(line, _)| line)
        .unwrap_or(close.0);

    let params_text = source_range(lines, line_idx, open_col + 1, close.0, close.1);
    let mut params = Vec::new();
    let mut has_annotation = false;
    for part in split_top_level_py(&params_text, b',') {
        let part = part.trim();
        if part.is_empty() || part == "self" || part == "cls" || part == "*" || part == "/" {
            continue;
        }
        let colon = find_top_level_byte(part, b':');
        let eq = find_assignment_eq(part, colon.map_or(0, |colon| colon + 1));
        let name_text = match (colon, eq) {
            (Some(colon), Some(eq)) => &part[..colon.min(eq)],
            (Some(colon), None) => &part[..colon],
            (None, Some(eq)) => &part[..eq],
            (None, None) => part,
        };
        let name = name_text.trim().trim_start_matches('*').trim();
        if name.is_empty() {
            continue;
        }
        let annotation = colon.map(|colon| {
            let end = eq.unwrap_or(part.len());
            part[colon + 1..end].trim().to_owned()
        });
        let default = eq.map(|eq| part[eq + 1..].trim().to_owned());
        if annotation.is_some() {
            has_annotation = true;
        }
        params.push(ParamInfo {
            name: name.to_owned(),
            annotation,
            default,
        });
    }

    let return_annotation =
        find_signature_colon(masked, close, sig_end_line).and_then(|(colon_line, colon_col)| {
            let mut ret = if colon_line == close.0 {
                lines[close.0][close.1 + 1..colon_col].to_owned()
            } else {
                let mut text = lines[close.0][close.1 + 1..].to_owned();
                for line in lines.iter().take(colon_line).skip(close.0 + 1) {
                    text.push('\n');
                    text.push_str(line);
                }
                text.push('\n');
                text.push_str(&lines[colon_line][..colon_col]);
                text
            };
            if let Some(rest) = ret.trim_start().strip_prefix("->") {
                ret = rest.to_owned();
            }
            let ret = strip_outer_parens(ret.trim()).to_owned();
            (!ret.is_empty()).then_some(ret)
        });
    let return_refs = return_annotation
        .as_deref()
        .map(collect_type_refs)
        .unwrap_or_default();
    if return_annotation.is_some() {
        has_annotation = true;
    }
    Some(HandlerInfo {
        name: name.to_owned(),
        def_line: line_idx,
        sig_end_line,
        params,
        return_refs,
        has_annotation,
    })
}

pub(super) fn find_signature_colon(
    masked: &[MaskedLine],
    close: (usize, usize),
    sig_end_line: usize,
) -> Option<(usize, usize)> {
    let mut depth = 0isize;
    for (line_idx, line) in masked
        .iter()
        .enumerate()
        .take(sig_end_line + 1)
        .skip(close.0)
    {
        let bytes = line.text.as_bytes();
        let from = if line_idx == close.0 { close.1 + 1 } else { 0 };
        for (col, &byte) in bytes.iter().enumerate().skip(from) {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b':' if depth == 0 => return Some((line_idx, col)),
                _ => {}
            }
        }
    }
    None
}
