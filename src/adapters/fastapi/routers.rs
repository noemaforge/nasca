//! APIRouter, include_router, and add_api_route declaration scanning.

use super::*;

// ---------------------------------------------------------------------------
// Router and include declarations
// ---------------------------------------------------------------------------

pub(super) fn scan_routers(masked: &[MaskedLine], lines: &[String]) -> Vec<RouterDecl> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < masked.len() {
        if !masked[i].statement {
            i += 1;
            continue;
        }
        let text = &masked[i].text;
        let trimmed = text.trim_start();
        if trimmed.starts_with('@')
            || keyword_rest(trimmed, "def").is_some()
            || keyword_rest(trimmed, "async").is_some()
            || keyword_rest(trimmed, "class").is_some()
            || keyword_rest(trimmed, "if").is_some()
            || keyword_rest(trimmed, "for").is_some()
            || keyword_rest(trimmed, "while").is_some()
            || keyword_rest(trimmed, "with").is_some()
        {
            i += 1;
            continue;
        }
        let end = logical_statement_end(masked, i);
        let joined_masked = masked[i..=end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let joined_orig = lines[i..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        let Some(eq) = find_assignment_eq(&joined_masked, 0) else {
            i = end + 1;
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
            i = end + 1;
            continue;
        }
        let rhs = clean_orig[eq + 1..].trim();
        let Some((callee, args)) = parse_python_call(rhs) else {
            i = end + 1;
            continue;
        };
        let last = last_dotted_component(callee);
        let kind = match last {
            "FastAPI" => RouterKind::App,
            "APIRouter" => RouterKind::Router,
            _ => {
                i = end + 1;
                continue;
            }
        };
        let (prefix_expr, dependencies) = parse_router_constructor_args(args);
        let keywords = call_keywords(args);
        out.push(RouterDecl {
            name: name.to_owned(),
            kind,
            prefix_expr,
            prefix: PrefixValue::Static(String::new()),
            dependencies,
            title_expr: keyword_value(&keywords, "title").map(str::to_owned),
            title: None,
            version_expr: keyword_value(&keywords, "version").map(str::to_owned),
            version: None,
            include_in_schema: static_bool_arg(&keywords, "include_in_schema"),
        });
        i = end + 1;
    }
    out
}

/// Top-level `key=value` keywords of a call argument list.
pub(super) fn call_keywords(args: &str) -> Vec<(String, String)> {
    let mut keywords = Vec::new();
    for arg in split_top_level_py(args, b',') {
        let arg = arg.trim();
        if arg.is_empty() {
            continue;
        }
        if let Some(eq) = find_top_level_byte(arg, b'=') {
            keywords.push((arg[..eq].trim().to_owned(), arg[eq + 1..].trim().to_owned()));
        }
    }
    keywords
}

/// Static `True`/`False` keyword value (`None` when absent or dynamic).
pub(super) fn static_bool_arg(keywords: &[(String, String)], key: &str) -> Option<bool> {
    match keyword_value(keywords, key)?.trim() {
        "True" => Some(true),
        "False" => Some(false),
        _ => None,
    }
}

/// Extract `prefix=` and `dependencies=` from a `FastAPI(...)`/`APIRouter(...)`
/// argument list.
pub(super) fn parse_router_constructor_args(args: &str) -> (Option<String>, Vec<String>) {
    let mut prefix = None;
    let mut dependencies = Vec::new();
    for (key, value) in call_keywords(args) {
        match key.as_str() {
            "prefix" => prefix = Some(value),
            "dependencies" => dependencies.extend(extract_depends(&value)),
            _ => {}
        }
    }
    (prefix, dependencies)
}

/// Every `Depends(...)`/`Security(...)` argument in an expression.
pub(super) fn extract_depends(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut search = 0usize;
    while let Some(offset) = value[search..].find("Depends") {
        let idx = search + offset;
        let end = idx + "Depends".len();
        if !is_simple_boundary(value, idx, end) {
            search = end;
            continue;
        }
        let open = skip_ws(value, end);
        if value.as_bytes().get(open) != Some(&b'(') {
            search = end;
            continue;
        }
        let Some(close) = matching_py_delim(value, open, b'(', b')') else {
            break;
        };
        out.push(value[open + 1..close].trim().to_owned());
        search = close + 1;
    }
    let mut search = 0usize;
    while let Some(offset) = value[search..].find("Security") {
        let idx = search + offset;
        let end = idx + "Security".len();
        if !is_simple_boundary(value, idx, end) {
            search = end;
            continue;
        }
        let open = skip_ws(value, end);
        if value.as_bytes().get(open) != Some(&b'(') {
            search = end;
            continue;
        }
        let Some(close) = matching_py_delim(value, open, b'(', b')') else {
            break;
        };
        // Keep the `Security(...)` wrapper: unlike `Depends(...)`, a Security
        // dependency is a security scheme by definition, and callers use the
        // wrapper to tell the two apart.
        out.push(format!("Security({})", value[open + 1..close].trim()));
        search = close + 1;
    }
    out
}

pub(super) fn is_simple_boundary(text: &str, start: usize, end: usize) -> bool {
    let left = text[..start]
        .chars()
        .next_back()
        .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
    let right = text[end..]
        .chars()
        .next()
        .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
    left && right
}

pub(super) fn scan_includes(masked: &[MaskedLine], lines: &[String]) -> Vec<IncludeCall> {
    let mut out = Vec::new();
    for (line_idx, line) in masked.iter().enumerate() {
        if !line.statement {
            continue;
        }
        let mut search = 0usize;
        while let Some(offset) = line.text[search..].find(".include_router") {
            let dot = search + offset;
            let token_end = dot + ".include_router".len();
            // Receiver: dotted chain immediately before the dot.
            let receiver_start = scan_dotted_chain_start(&line.text, dot);
            let owner = line.text[receiver_start..dot].trim().to_owned();
            let open = skip_ws(&line.text, token_end);
            let Some((close_line, close_col)) =
                find_matching_bracket(masked, line_idx, open, b'(', b')')
            else {
                break;
            };
            let joined_orig = lines[line_idx..=close_line].join("\n");
            let clean_orig = strip_py_comments_preserve_len(&joined_orig);
            let start_off = masked_joined_offset(masked, line_idx, line_idx, open + 1);
            let end_off = masked_joined_offset(masked, line_idx, close_line, close_col);
            let args_text = &clean_orig[start_off..end_off];
            let mut target = None;
            let mut prefix_expr = None;
            let mut dependencies = Vec::new();
            for (arg_idx, arg) in split_top_level_py(args_text, b',').into_iter().enumerate() {
                let arg = arg.trim();
                if arg.is_empty() {
                    continue;
                }
                match find_top_level_byte(arg, b'=') {
                    Some(eq) => {
                        let key = arg[..eq].trim();
                        let value = arg[eq + 1..].trim();
                        match key {
                            "prefix" => prefix_expr = Some(value.to_owned()),
                            "dependencies" => dependencies.extend(extract_depends(value)),
                            _ => {}
                        }
                    }
                    None if arg_idx == 0 => target = Some(arg.to_owned()),
                    None => {}
                }
            }
            if let Some(target) = target
                && !owner.is_empty()
            {
                let keywords = call_keywords(args_text);
                out.push(IncludeCall {
                    owner,
                    target,
                    prefix_expr,
                    prefix: PrefixValue::Static(String::new()),
                    dependencies,
                    include_in_schema: static_bool_arg(&keywords, "include_in_schema"),
                });
            }
            search = if close_line == line_idx {
                close_col + 1
            } else {
                line.text.len()
            };
        }
    }
    out
}

/// `<owner>.add_api_route(...)` / `<owner>.add_route(...)` registrations.
///
/// Unlike decorators, these are only surfaced when they hide an operation
/// (`include_in_schema=False`, or a hidden owner router/mount): visible
/// registrations are outside the supported discovery surface and produce no
/// task. Hidden ones become `hidden_from_schema` exclusions in
/// [`discover_repo`].
pub(super) fn scan_api_route_calls(masked: &[MaskedLine], lines: &[String]) -> Vec<ApiRouteCall> {
    let mut out = Vec::new();
    for (line_idx, line) in masked.iter().enumerate() {
        if !line.statement {
            continue;
        }
        for token in [".add_api_route", ".add_route"] {
            let mut search = 0usize;
            while let Some(offset) = line.text[search..].find(token) {
                let dot = search + offset;
                let token_end = dot + token.len();
                if line
                    .text
                    .as_bytes()
                    .get(token_end)
                    .is_some_and(|byte| is_ident_byte(*byte))
                {
                    search = token_end;
                    continue;
                }
                let receiver_start = scan_dotted_chain_start(&line.text, dot);
                let owner = line.text[receiver_start..dot].trim().to_owned();
                let open = skip_ws(&line.text, token_end);
                if line.text.as_bytes().get(open) != Some(&b'(') {
                    search = token_end;
                    continue;
                }
                let Some((close_line, close_col)) =
                    find_matching_bracket(masked, line_idx, open, b'(', b')')
                else {
                    break;
                };
                let joined_orig = lines[line_idx..=close_line].join("\n");
                let clean_orig = strip_py_comments_preserve_len(&joined_orig);
                let start_off = masked_joined_offset(masked, line_idx, line_idx, open + 1);
                let end_off = masked_joined_offset(masked, line_idx, close_line, close_col);
                let args_text = &clean_orig[start_off..end_off];
                let keywords = call_keywords(args_text);
                let positional: Vec<&str> = split_top_level_py(args_text, b',')
                    .into_iter()
                    .map(str::trim)
                    .filter(|arg| !arg.is_empty() && find_top_level_byte(arg, b'=').is_none())
                    .collect();
                let path_text = keyword_value(&keywords, "path")
                    .or_else(|| positional.first().copied())
                    .unwrap_or("");
                let path = parse_path_arg(path_text, &joined_orig, line_idx, 0);
                let methods = match keyword_value(&keywords, "methods") {
                    Some(methods_text) => static_methods_list(methods_text),
                    None => vec![Method::Get],
                };
                if !owner.is_empty() {
                    out.push(ApiRouteCall {
                        owner,
                        path,
                        methods,
                        include_in_schema: static_bool_arg(&keywords, "include_in_schema"),
                    });
                }
                search = if close_line == line_idx {
                    close_col + 1
                } else {
                    line.text.len()
                };
            }
        }
    }
    out
}

/// Start of the dotted identifier chain ending at `end` (exclusive).
pub(super) fn scan_dotted_chain_start(text: &str, end: usize) -> usize {
    let bytes = text.as_bytes();
    let mut start = end;
    while start > 0 {
        let byte = bytes[start - 1];
        if is_ident_byte(byte) || (byte == b'.' && start >= 2 && is_ident_byte(bytes[start - 2])) {
            start -= 1;
        } else {
            break;
        }
    }
    start
}
