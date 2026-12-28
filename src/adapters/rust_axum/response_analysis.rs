//! Response expression analysis, transport classification, and status anchor tables.

use super::*;

/// Collect simple function-call identifier names from a handler body.
pub(super) fn scan_body_callee_names(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut names = BTreeSet::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(body, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(body, i);
            let name = &body[i..end];
            let prev_is_member = i > 0 && bytes[i - 1] == b'.';
            let mut j = skip_ws_bytes(bytes, end);
            if body[j..].starts_with("::<")
                && let Some(angle_close) = find_matching_angle(body, j + 2)
            {
                j = skip_ws_bytes(bytes, angle_close + 1);
            }
            if !prev_is_member && bytes.get(j) == Some(&b'(') {
                names.insert(name.to_owned());
            }
            i = end;
            continue;
        }
        i = advance_char(body, i);
    }
    names.into_iter().collect()
}

/// Whether a body-inspected return (`impl Trait` or concrete `Response`)
/// contains response construction whose schema type cannot be determined.
pub(super) fn body_response_is_opaque(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    body: &str,
    _inspection: BodyInspection,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let mut found_response = false;
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(body, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(body, i);
            let wrapper = &body[i..end];
            if matches!(wrapper, "Json" | "Query" | "Path" | "Extension") {
                let mut j = skip_ws_bytes(bytes, end);
                let mut resolved = false;
                if body[j..].starts_with("::<") {
                    let Some(angle_close) = find_matching_angle(body, j + 2) else {
                        return true;
                    };
                    let type_text = strip_comments(&body[j + 3..angle_close], true);
                    collect_type_seeds(&type_text, seeds);
                    resolved = true;
                    j = skip_ws_bytes(bytes, angle_close + 1);
                }
                if bytes.get(j) == Some(&b'(')
                    && let Some(close) = find_matching_delim(body, j, b'(', b')')
                {
                    found_response = true;
                    if !resolved {
                        let arg = body[j + 1..close].trim();
                        if !payload_is_resolved(ctx, file_idx, arg, locals, seeds) {
                            return true;
                        }
                    }
                    i = close + 1;
                    continue;
                }
                if resolved {
                    continue;
                }
            }
            i = end;
            continue;
        }
        i = advance_char(body, i);
    }
    if found_response {
        return false;
    }
    !response_tail_expressions_are_resolved(ctx, file_idx, body, locals, seeds)
}

/// Extract top-level tail and explicit `return` expressions from a function
/// body, then require each to be a recognized resolved response expression.
fn response_tail_expressions_are_resolved(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    body: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let expressions = extract_response_expressions(body);
    if expressions.is_empty() {
        return false;
    }
    expressions
        .iter()
        .all(|expr| expression_is_resolved(ctx, file_idx, expr, locals, seeds))
}

fn extract_response_expressions(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut returns = BTreeSet::new();
    let mut tail_start = 0usize;
    let mut depth = 0isize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(body, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
                continue;
            }
            b')' | b']' => {
                depth -= 1;
                i += 1;
                continue;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    let rest = body[i + 1..].trim();
                    let is_final_match = body[tail_start..i].trim_start().starts_with("match ");
                    if !rest.is_empty() || !is_final_match {
                        tail_start = i + 1;
                    }
                }
                i += 1;
                continue;
            }
            b';' if depth == 0 => {
                tail_start = i + 1;
                i += 1;
                continue;
            }
            _ => {}
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(body, i);
            if &body[i..end] == "return" {
                let start = skip_ws_bytes(bytes, end);
                let mut expr_end = None;
                let mut local_depth = 0isize;
                let mut k = start;
                while k < bytes.len() {
                    if let Some(next) = skip_noncode_at(body, k) {
                        k = next;
                        continue;
                    }
                    if k >= bytes.len() {
                        break;
                    }
                    match bytes[k] {
                        b'(' | b'[' | b'{' => local_depth += 1,
                        b')' | b']' | b'}' => local_depth -= 1,
                        b';' if local_depth == 0 => {
                            expr_end = Some(k);
                            break;
                        }
                        _ => {}
                    }
                    k = advance_char(body, k);
                }
                let end_idx = expr_end.unwrap_or(bytes.len());
                let expr = body[start..end_idx].trim();
                if !expr.is_empty() {
                    returns.insert(expr.to_owned());
                }
                i = end_idx.max(end);
                continue;
            }
            i = end;
            continue;
        }
        i = advance_char(body, i);
    }
    let mut out: Vec<String> = returns.into_iter().collect();
    let tail = body[tail_start.min(body.len())..].trim();
    if !tail.is_empty() {
        out.push(tail.to_owned());
    }
    out
}

pub(super) fn is_serialization_path(path: &str, last: &str) -> bool {
    matches!(last, "to_string" | "to_vec" | "to_value" | "to_writer")
        && (path.contains("serde_json") || path.contains("serde::"))
}

pub(super) fn non_schema_constructor_path(path: &str, last: &str) -> bool {
    let path_has = |name: &str| path.split("::").any(|part| part.trim() == name);
    if path_has("StatusCode") {
        return true;
    }
    if path_has("ServeFile") {
        return true;
    }
    if path_has("Response") && matches!(last, "builder" | "new") {
        return true;
    }
    if path_has("Body") && matches!(last, "from_stream" | "from" | "empty") {
        return true;
    }
    if path_has("HeaderValue")
        && matches!(
            last,
            "from_static" | "from" | "from_str" | "new" | "try_from"
        )
    {
        return true;
    }
    if path_has("HeaderName") && matches!(last, "from_static" | "from" | "new") {
        return true;
    }
    path_has("String") && matches!(last, "from" | "new")
}

pub(super) fn scan_serialization_call(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    text: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> Option<bool> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(text, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            if let Some((path, rest)) = leading_path(&text[i..]) {
                let last = last_path_segment(path);
                if is_serialization_path(path, last) {
                    let rest_start = rest.len();
                    let trimmed_start = rest.trim_start();
                    let offset = i + rest_start - trimmed_start.len();
                    if bytes.get(offset) == Some(&b'(')
                        && let Some(close) = find_matching_delim(text, offset, b'(', b')')
                    {
                        let args = &text[offset + 1..close];
                        let all_resolved = split_top_level(args, ',')
                            .into_iter()
                            .filter(|arg| !arg.trim().is_empty())
                            .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds));
                        return Some(all_resolved);
                    }
                }
            }
            let end = scan_ident_end(text, i);
            i = end;
            continue;
        }
        i = advance_char(text, i);
    }
    None
}

fn split_top_level_chain(text: &str) -> (&str, Vec<&str>) {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut boundaries = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(text, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'.' if depth == 0
                && bytes.get(i + 1) != Some(&b'.')
                && (i == 0 || bytes[i - 1] != b'.') =>
            {
                boundaries.push(i);
            }
            _ => {}
        }
        i = advance_char(text, i);
    }
    let Some(&first) = boundaries.first() else {
        return (text, Vec::new());
    };
    let base = text[..first].trim();
    let mut chain = Vec::new();
    for (idx, &start) in boundaries.iter().enumerate() {
        let end = boundaries.get(idx + 1).copied().unwrap_or(bytes.len());
        chain.push(text[start..end].trim());
    }
    (base, chain)
}

pub(super) fn expression_is_resolved(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    expr: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let cleaned = strip_comments(expr, true);
    let mut text = cleaned.trim().trim_end_matches(';').trim();
    while let Some(stripped) = text.strip_suffix('?') {
        text = stripped.trim_end();
    }
    let text = strip_reference(text).trim();
    if text.is_empty() {
        return false;
    }
    if is_json_macro(text) || is_literal_expression(text) {
        return true;
    }
    if let Some(path) = struct_literal_type_path(text) {
        collect_type_seeds(path, seeds);
        return true;
    }
    if starts_with_word(text, "match") {
        return match_expression_is_resolved(ctx, file_idx, text, locals, seeds);
    }
    let (base, chain) = split_top_level_chain(text);
    let has_on_upgrade = chain
        .iter()
        .any(|segment| segment.trim().starts_with(".on_upgrade("));
    if !expression_base_is_resolved(ctx, file_idx, base, locals, seeds) {
        if has_on_upgrade && !base.trim().is_empty() {
            return true;
        }
        return false;
    }
    for segment in chain {
        let Some(segment) = segment.trim().strip_prefix('.') else {
            return false;
        };
        let name_end = scan_ident_end(segment, 0);
        let name = &segment[..name_end];
        let rest = segment[name_end..].trim();
        match name {
            "await" | "into_response" | "unwrap" | "into" | "to_string" | "to_owned" | "clone"
            | "finish" | "to_vec" | "as_str" | "as_bytes" => {
                if !rest.is_empty()
                    && !(rest.starts_with('(')
                        && find_matching_delim(rest, 0, b'(', b')')
                            == Some(rest.len().saturating_sub(1)))
                {
                    return false;
                }
            }
            "expect" => {
                if rest.starts_with('(')
                    && find_matching_delim(rest, 0, b'(', b')')
                        == Some(rest.len().saturating_sub(1))
                {
                    let args = &rest[1..rest.len() - 1];
                    if !split_top_level(args, ',')
                        .into_iter()
                        .filter(|arg| !arg.trim().is_empty())
                        .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds))
                    {
                        return false;
                    }
                } else {
                    return false;
                }
            }
            "body" | "status" | "header" | "headers" | "extension" => {
                if !rest.starts_with('(')
                    || find_matching_delim(rest, 0, b'(', b')')
                        != Some(rest.len().saturating_sub(1))
                {
                    return false;
                }
                let args = &rest[1..rest.len() - 1];
                if !split_top_level(args, ',')
                    .into_iter()
                    .filter(|arg| !arg.trim().is_empty())
                    .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds))
                {
                    return false;
                }
            }
            "on_upgrade" => {
                if rest.starts_with('(')
                    && find_matching_delim(rest, 0, b'(', b')')
                        == Some(rest.len().saturating_sub(1))
                {
                    return true;
                }
                return false;
            }
            _ => return false,
        }
    }
    true
}

fn expression_base_is_resolved(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    base: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let base = base.trim();
    if base.is_empty() {
        return false;
    }
    if struct_literal_type_path(base).is_some_and(|path| {
        collect_type_seeds(path, seeds);
        true
    }) {
        return true;
    }
    if base.starts_with('(')
        && find_matching_delim(base, 0, b'(', b')') == Some(base.len().saturating_sub(1))
    {
        let inner = &base[1..base.len() - 1];
        let parts: Vec<&str> = split_top_level(inner, ',')
            .into_iter()
            .filter(|part| !part.trim().is_empty())
            .collect();
        if parts.is_empty() {
            return true;
        }
        return parts
            .into_iter()
            .all(|part| expression_is_resolved(ctx, file_idx, part, locals, seeds));
    }
    if base.starts_with('[')
        && find_matching_delim(base, 0, b'[', b']') == Some(base.len().saturating_sub(1))
    {
        let inner = &base[1..base.len() - 1];
        return split_top_level(inner, ',')
            .into_iter()
            .filter(|part| !part.trim().is_empty())
            .all(|part| expression_is_resolved(ctx, file_idx, part, locals, seeds));
    }
    let Some((path, rest)) = leading_path(base) else {
        return false;
    };
    let rest = rest.trim();
    let last = last_path_segment(path);
    if rest.starts_with('(')
        && find_matching_delim(rest, 0, b'(', b')') == Some(rest.len().saturating_sub(1))
    {
        let args = &rest[1..rest.len() - 1];
        if matches!(last, "Ok" | "Some") {
            return !args.trim().is_empty()
                && split_top_level(args, ',')
                    .into_iter()
                    .filter(|arg| !arg.trim().is_empty())
                    .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds));
        }
        if last == "Err" {
            return true;
        }
        if is_serialization_path(path, last) {
            return split_top_level(args, ',')
                .into_iter()
                .filter(|arg| !arg.trim().is_empty())
                .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds));
        }
        if non_schema_constructor_path(path, last) {
            if path.contains("Response") && last == "new" {
                return split_top_level(args, ',')
                    .into_iter()
                    .filter(|arg| !arg.trim().is_empty())
                    .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds));
            }
            if path.contains("HeaderValue") || path.contains("HeaderName") {
                return split_top_level(args, ',')
                    .into_iter()
                    .filter(|arg| !arg.trim().is_empty())
                    .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds));
            }
            return true;
        }
        if let Some((callee_file, callee_def)) = lookup_fn(ctx.files, ctx.fn_index, file_idx, last)
        {
            return ctx
                .analyzed
                .borrow()
                .contains(&(callee_file, callee_def.def_start));
        }
        return false;
    }
    if rest.is_empty() {
        if locals.resolved.contains(last) {
            return true;
        }
        if last.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
            && !NON_SCHEMA_TYPE_NAMES.contains(&last)
        {
            collect_type_seeds(last, seeds);
            return true;
        }
        if path.starts_with("StatusCode::") {
            return true;
        }
    }
    false
}

fn match_expression_is_resolved(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    expr: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let bytes = expr.as_bytes();
    let mut open = None;
    let mut i = "match".len();
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(expr, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'{' {
            open = Some(i);
            break;
        }
        i = advance_char(expr, i);
    }
    let Some(open) = open else {
        return false;
    };
    let Some(close) = find_matching_delim(expr, open, b'{', b'}') else {
        return false;
    };
    let scrutinee = expr["match".len()..open].trim();
    let trusted_bindings = scrutinee.contains("ServeFile")
        || scrutinee.contains(".oneshot")
        || scrutinee.contains("Response");
    let inner = &expr[open + 1..close];
    let arms = split_match_arms(inner);
    if arms.is_empty() {
        return false;
    }
    for (pattern, arm_expr) in arms {
        let mut arm_locals = locals.clone();
        if trusted_bindings {
            for ident in pattern_identifiers(pattern) {
                arm_locals.resolved.insert(ident);
            }
        }
        if !expression_is_resolved(ctx, file_idx, arm_expr, &arm_locals, seeds) {
            return false;
        }
    }
    true
}

fn split_match_arms(inner: &str) -> Vec<(&str, &str)> {
    let bytes = inner.as_bytes();
    let mut arms = Vec::new();
    let mut i = 0usize;
    let mut depth = 0isize;
    let mut arm_start = 0usize;
    let mut arrow = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(inner, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 && bytes.get(i + 1) == Some(&b'>') && arrow.is_none() => {
                arrow = Some(i);
                i += 2;
                continue;
            }
            b',' if depth == 0 && arrow.is_some() => {
                let pattern = inner[arm_start..arrow.unwrap()].trim();
                let expr = inner[arrow.unwrap() + 2..i].trim();
                if !expr.is_empty() {
                    arms.push((pattern, expr));
                }
                arm_start = i + 1;
                arrow = None;
            }
            _ => {}
        }
        i = advance_char(inner, i);
    }
    if let Some(arrow) = arrow {
        let pattern = inner[arm_start..arrow].trim();
        let expr = inner[arrow + 2..].trim();
        if !expr.is_empty() {
            arms.push((pattern, expr));
        }
    }
    arms
}

fn pattern_identifiers(pattern: &str) -> Vec<String> {
    let bytes = pattern.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(pattern, i);
            let ident = &pattern[i..end];
            if ident != "_" && ident != "Ok" && ident != "Err" && ident != "Some" && ident != "None"
            {
                out.push(ident.to_owned());
            }
            i = end;
            continue;
        }
        i = advance_char(pattern, i);
    }
    out
}

fn starts_with_word(text: &str, keyword: &str) -> bool {
    text.strip_prefix(keyword).is_some_and(|rest| {
        rest.is_empty()
            || rest
                .chars()
                .next()
                .is_some_and(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'))
    })
}

/// Whether the argument of a `Json(...)`/`Query(...)`/`Path(...)` expression
/// is a known no-schema literal/struct literal/local, or carries a leading
/// type path whose seed was collected. Anything else is opaque.
fn payload_is_resolved(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    arg: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let cleaned = strip_comments(arg, true);
    let arg = cleaned.trim();
    if arg.is_empty() {
        return false;
    }
    if is_json_macro(arg) || is_literal_expression(arg) {
        return true;
    }
    if let Some(path) = struct_literal_type_path(arg) {
        collect_type_seeds(path, seeds);
        return true;
    }
    if let Some((path, rest)) = leading_path(arg) {
        let rest_trimmed = rest.trim();
        if rest_trimmed.is_empty() {
            let last = last_path_segment(path);
            if locals.resolved.contains(last) {
                return true;
            }
            // Unit struct / enum constructor (`Json(Foo)`), or a bare type
            // path value: collect the leading type seed and resolve.
            if last.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
                && !NON_SCHEMA_TYPE_NAMES.contains(&last)
            {
                collect_type_seeds(last, seeds);
                return true;
            }
        } else if rest_trimmed.starts_with('(') {
            // A call to a resolved repository helper (for example
            // `Json(rpc_error(...))`): seed its return type from the known
            // signature; unresolved callees stay opaque.
            let last = last_path_segment(path);
            if let Some((callee_file, callee_def)) =
                resolve_fn_key(ctx.files, ctx.fn_index, file_idx, last)
            {
                let signature = strip_comments(
                    &ctx.files[callee_file].source[callee_def.def_start..callee_def.sig_end],
                    true,
                );
                let mut unknown = false;
                let inspection = parse_signature_seeds(&signature, false, seeds, &mut unknown);
                return !unknown && inspection.is_none();
            }
        }
    }
    false
}

pub(super) fn lookup_fn<'a>(
    files: &'a [FileData],
    fn_index: &HashMap<String, Vec<FnKey>>,
    current_file: usize,
    name: &str,
) -> Option<(usize, &'a FnDef)> {
    let keys = fn_index.get(name)?;
    let key = keys
        .iter()
        .find(|key| key.file_idx == current_file)
        .or_else(|| keys.first())?;
    Some((key.file_idx, &files[key.file_idx].fns[key.fn_idx]))
}

pub(super) fn classify_transport(code: &str) -> Transport {
    if contains_code_identifier(code, "Sse") || contains_outside_comments(code, "text/event-stream")
    {
        Transport::Sse
    } else if contains_code_identifier(code, "WebSocketUpgrade")
        || contains_code_identifier(code, "WebSocket")
        || contains_code_path(code, &["extract", "ws"])
    {
        Transport::Websocket
    } else {
        Transport::Http
    }
}

// ---------------------------------------------------------------------------
// Serde schema discovery (Phase 1.5)
// ---------------------------------------------------------------------------

/// Implicit-200 return-expression markers for axum handlers (blueprint §4).
pub(super) const IMPLICIT_OK_MARKERS: &[&str] =
    &["Json(", "map(Json)", "IntoResponse", "(StatusCode::OK"];

/// Item-defining macros scanned transparently: their brace bodies contain
/// real `struct`/`enum` definitions (conditionally compiled items, pinned
/// structs, pasted names, flag structs), unlike template macros such as
/// `quote!` or `json!` whose token trees are skipped.
pub(super) const TRANSPARENT_ITEM_MACROS: &[&str] = &[
    "cfg_if",
    "pin_project",
    "pin_project_lite",
    "paste",
    "bitflags",
];

/// Axum/Rust status symbol spellings accepted for `code`.
pub(super) fn status_symbols_for(code: u16) -> &'static [&'static str] {
    match code {
        200 => &["StatusCode::OK"],
        201 => &["StatusCode::CREATED"],
        202 => &["StatusCode::ACCEPTED"],
        204 => &["StatusCode::NO_CONTENT"],
        206 => &["StatusCode::PARTIAL_CONTENT"],
        301 => &["StatusCode::MOVED_PERMANENTLY"],
        302 => &["StatusCode::FOUND"],
        304 => &["StatusCode::NOT_MODIFIED"],
        307 => &["StatusCode::TEMPORARY_REDIRECT"],
        308 => &["StatusCode::PERMANENT_REDIRECT"],
        400 => &["StatusCode::BAD_REQUEST"],
        401 => &["StatusCode::UNAUTHORIZED"],
        402 => &["StatusCode::PAYMENT_REQUIRED"],
        403 => &["StatusCode::FORBIDDEN"],
        404 => &["StatusCode::NOT_FOUND"],
        405 => &["StatusCode::METHOD_NOT_ALLOWED"],
        406 => &["StatusCode::NOT_ACCEPTABLE"],
        408 => &["StatusCode::REQUEST_TIMEOUT"],
        409 => &["StatusCode::CONFLICT"],
        410 => &["StatusCode::GONE"],
        411 => &["StatusCode::LENGTH_REQUIRED"],
        412 => &["StatusCode::PRECONDITION_FAILED"],
        413 => &["StatusCode::PAYLOAD_TOO_LARGE"],
        414 => &["StatusCode::URI_TOO_LONG"],
        415 => &["StatusCode::UNSUPPORTED_MEDIA_TYPE"],
        416 => &["StatusCode::RANGE_NOT_SATISFIABLE"],
        418 => &["StatusCode::IM_A_TEAPOT"],
        422 => &["StatusCode::UNPROCESSABLE_ENTITY"],
        423 => &["StatusCode::LOCKED"],
        425 => &["StatusCode::TOO_EARLY"],
        426 => &["StatusCode::UPGRADE_REQUIRED"],
        428 => &["StatusCode::PRECONDITION_REQUIRED"],
        429 => &["StatusCode::TOO_MANY_REQUESTS"],
        431 => &["StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE"],
        451 => &["StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS"],
        500 => &["StatusCode::INTERNAL_SERVER_ERROR"],
        501 => &["StatusCode::NOT_IMPLEMENTED"],
        502 => &["StatusCode::BAD_GATEWAY"],
        503 => &["StatusCode::SERVICE_UNAVAILABLE"],
        504 => &["StatusCode::GATEWAY_TIMEOUT"],
        505 => &["StatusCode::HTTP_VERSION_NOT_SUPPORTED"],
        507 => &["StatusCode::INSUFFICIENT_STORAGE"],
        511 => &["StatusCode::NETWORK_AUTHENTICATION_REQUIRED"],
        _ => &[],
    }
}
