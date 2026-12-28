//! Route, fallback, method-router, and handler-reference scanning.

use super::*;

// ---------------------------------------------------------------------------
// Route scanning
// ---------------------------------------------------------------------------

pub(super) enum HandlerRef {
    Function(String),
    Inline(String),
    Unknown,
}

pub(super) struct RouteCall {
    pub(super) method: Method,
    pub(super) path: String,
    is_fallback: bool,
    pub(super) operation_citation: Citation,
    handler: HandlerRef,
}

pub(super) struct RouteScan {
    pub(super) routes: Vec<RouteCall>,
    pub(super) exclusions: Vec<AdapterExclusion>,
}

impl RouteScan {
    pub(super) fn new() -> Self {
        Self {
            routes: Vec::new(),
            exclusions: Vec::new(),
        }
    }
}

struct MethodCall {
    method: Method,
    handler: HandlerRef,
    start: usize,
    end: usize,
}

pub(super) fn scan_route_calls(
    files: &[FileData],
    consts: &ConstIndex,
    file_idx: usize,
) -> RouteScan {
    let file = &files[file_idx];
    let source = file.source.as_str();
    let lines = &file.lines;
    let rel = file.rel.as_str();
    let method_router_vars = scan_method_router_vars(source);
    let bytes = source.as_bytes();
    let mut scan = RouteScan::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let ident_end = scan_ident_end(source, i);
            if &source[i..ident_end] == "macro_rules" {
                // A `macro_rules!` token tree is a template, not routes.
                let bang = skip_trivia_until(source, ident_end, bytes.len());
                if bytes.get(bang) == Some(&b'!') {
                    let name_end =
                        scan_ident_end(source, skip_trivia_until(source, bang + 1, bytes.len()));
                    let open = skip_trivia_until(source, name_end, bytes.len());
                    if bytes.get(open) == Some(&b'{')
                        && let Some(close) = find_matching_delim(source, open, b'{', b'}')
                    {
                        i = close + 1;
                        continue;
                    }
                }
            }
            i = ident_end;
            continue;
        }
        if bytes[i] == b'.' {
            let ident_start = i + 1;
            let ident_end = scan_ident_end(source, ident_start);
            let ident = &source[ident_start..ident_end];
            if matches!(
                ident,
                "route" | "route_service" | "fallback" | "fallback_service" | "merge"
            ) {
                let after = skip_trivia_until(source, ident_end, bytes.len());
                if bytes.get(after) == Some(&b'(')
                    && let Some(close) = find_matching_delim(source, after, b'(', b')')
                {
                    match ident {
                        "route" => {
                            let parsed = parse_route_call(
                                files,
                                consts,
                                file_idx,
                                i,
                                after,
                                close,
                                &method_router_vars,
                            );
                            scan.routes.extend(parsed.routes);
                            scan.exclusions.extend(parsed.exclusions);
                            i = close + 1;
                            continue;
                        }
                        "route_service" => {
                            let start = skip_trivia_until(source, after + 1, close);
                            let end = find_top_level_comma(source, start, close).unwrap_or(close);
                            match classify_path_expr(files, consts, file_idx, start, end) {
                                StaticPath::Valid(path) => scan.exclusions.push(
                                    AdapterExclusion::new(Method::Get, path, REASON_ROUTE_SERVICE),
                                ),
                                StaticPath::Invalid => scan.exclusions.push(AdapterExclusion::new(
                                    Method::Get,
                                    INVALID_PATH,
                                    REASON_INVALID_URL,
                                )),
                                StaticPath::Dynamic => scan.exclusions.push(AdapterExclusion::new(
                                    Method::Get,
                                    DYNAMIC_PATH,
                                    REASON_DYNAMIC_URL,
                                )),
                            }
                            i = close + 1;
                            continue;
                        }
                        "fallback" | "fallback_service" => {
                            if let Some(call) =
                                parse_fallback_call(source, lines, rel, i, after, close)
                            {
                                scan.routes.push(call);
                            } else {
                                scan.exclusions.push(AdapterExclusion::new(
                                    Method::Get,
                                    FALLBACK_PATH,
                                    REASON_OPERATION_SPAN_CAP,
                                ));
                            }
                            i = close + 1;
                            continue;
                        }
                        "merge" => {
                            // Keep scanning inside the merged router expression so
                            // inline `Router::new().route(...)` arguments are seen;
                            // routes in separately defined merged routers are found
                            // by their own file scans and deduped by route_key.
                            i = after + 1;
                            continue;
                        }
                        _ => {}
                    }
                }
            }
            i = if ident_end > ident_start {
                ident_end
            } else {
                i + 1
            };
            continue;
        }
        i = advance_char(source, i);
    }
    scan
}

/// How a route path expression resolved statically.
enum StaticPath {
    /// Folded to a valid route path.
    Valid(String),
    /// Folded to a string that is not a valid route path.
    Invalid,
    /// Could not be folded (runtime value).
    Dynamic,
}

/// Classify a path argument: valid literal/constant, statically invalid, or
/// not statically known.
fn classify_path_expr(
    files: &[FileData],
    consts: &ConstIndex,
    file_idx: usize,
    start: usize,
    end: usize,
) -> StaticPath {
    match resolve_path_expr(files, consts, file_idx, start, end) {
        Some(path) if is_valid_route_path(&path) => StaticPath::Valid(path),
        Some(_) => StaticPath::Invalid,
        None => StaticPath::Dynamic,
    }
}

fn parse_route_call(
    files: &[FileData],
    consts: &ConstIndex,
    file_idx: usize,
    dot_start: usize,
    open: usize,
    close: usize,
    method_router_vars: &HashMap<String, Vec<Method>>,
) -> RouteScan {
    let file = &files[file_idx];
    let source = file.source.as_str();
    let lines = &file.lines;
    let rel = file.rel.as_str();
    let mut result = RouteScan::new();
    let args_end = close;
    let path_pos = skip_trivia_until(source, open + 1, args_end);
    let Some(comma) = find_top_level_comma(source, path_pos, args_end) else {
        return result;
    };
    let path_end = comma;
    let methods_start = comma + 1;
    let method_calls = parse_method_calls(source, methods_start, args_end);

    let path = match classify_path_expr(files, consts, file_idx, path_pos, path_end) {
        StaticPath::Valid(path) => path,
        resolved => {
            // A path expression that cannot be folded (or is not a route
            // path) is reported instead of being silently dropped.
            let (path, reason) = match resolved {
                StaticPath::Invalid => (INVALID_PATH, REASON_INVALID_URL),
                _ => (DYNAMIC_PATH, REASON_DYNAMIC_URL),
            };
            if method_calls.is_empty() {
                result
                    .exclusions
                    .push(AdapterExclusion::new(Method::Get, path, reason));
            } else {
                for call in method_calls {
                    result
                        .exclusions
                        .push(AdapterExclusion::new(call.method, path, reason));
                }
            }
            return result;
        }
    };

    if method_calls.is_empty() {
        let expr_start = skip_trivia_until(source, methods_start, args_end);
        if expr_start >= args_end {
            return result;
        }
        if let Some(methods) = parse_simple_ident(source, expr_start, args_end)
            .and_then(|name| method_router_vars.get(&name).cloned())
        {
            for method in methods {
                result.exclusions.push(AdapterExclusion::new(
                    method,
                    path.clone(),
                    REASON_METHOD_ROUTER_VARIABLE,
                ));
            }
        } else {
            result.exclusions.push(AdapterExclusion::new(
                Method::Get,
                path,
                REASON_UNRESOLVED_METHOD_ROUTER,
            ));
        }
        return result;
    }
    // A path form OpenAPI cannot express faithfully (axum catch-all `*rest`
    // or `{*rest}`) is reported as an exclusion instead of being emitted as a
    // literal path segment.
    let template = normalize_path_template(&path);
    if !template.is_expressible() {
        for call in method_calls {
            result.exclusions.push(AdapterExclusion::new(
                call.method,
                path.clone(),
                REASON_UNSUPPORTED_PATH_TEMPLATE,
            ));
        }
        return result;
    }
    // A spelling the anchor gate's fail-closed comment stripper cuts at `#`
    // (a hashed raw string `r#"..."#` or a raw identifier `r#type`),
    // anywhere in the path expression including inside `concat!` or
    // parentheses, can never anchor.
    let unanchorable_path = path_expr_unanchorable(source, path_pos, path_end);
    for call in method_calls {
        if unanchorable_path {
            result.exclusions.push(AdapterExclusion::new(
                call.method,
                path.clone(),
                REASON_OPERATION_ANCHOR_UNAVAILABLE,
            ));
            continue;
        }
        let operation_citation =
            match select_operation_citation(lines, rel, dot_start, close, path_pos, &call, &path) {
                OperationCitation::Selected(citation) => citation,
                OperationCitation::AnchorUnavailable => {
                    result.exclusions.push(AdapterExclusion::new(
                        call.method,
                        path.clone(),
                        REASON_OPERATION_ANCHOR_UNAVAILABLE,
                    ));
                    continue;
                }
                OperationCitation::SpanCap => {
                    result.exclusions.push(AdapterExclusion::new(
                        call.method,
                        path.clone(),
                        REASON_OPERATION_SPAN_CAP,
                    ));
                    continue;
                }
            };
        result.routes.push(RouteCall {
            method: call.method,
            path: path.clone(),
            is_fallback: false,
            operation_citation,
            handler: call.handler,
        });
    }
    result
}

/// Outcome of picking the operation citation for one method call.
enum OperationCitation {
    /// The citation spans the declaration (and passes the anchor gate).
    Selected(Citation),
    /// The only citation the span cap allows cannot pass the anchor gate, so
    /// the route must be reported as an exclusion instead of being emitted
    /// doomed.
    AnchorUnavailable,
    /// No candidate span was short enough.
    SpanCap,
}

fn select_operation_citation(
    lines: &LineMap,
    rel: &str,
    dot_start: usize,
    close: usize,
    path_pos: usize,
    call: &MethodCall,
    path: &str,
) -> OperationCitation {
    let dot_line = lines.line_index(dot_start);
    let close_line = lines.line_index(close);
    if close_line.saturating_sub(dot_line) <= MAX_SPAN_LINE_DIFF as usize {
        let citation = lines.citation(rel, dot_line, close_line);
        if citation_anchors(&citation, call.method, path) {
            return OperationCitation::Selected(citation);
        }
        return OperationCitation::AnchorUnavailable;
    }
    let path_line = lines.line_index(path_pos);
    let method_start_line = lines.line_index(call.start);
    let method_end_line = lines.line_index(call.end.saturating_sub(1));
    let candidates = [
        (dot_line, method_end_line),
        (path_line, method_end_line),
        (path_line, close_line),
        (method_start_line, method_end_line),
        (method_start_line, close_line),
    ];
    for (start, end) in candidates {
        if end >= start && end - start <= MAX_SPAN_LINE_DIFF as usize {
            let citation = lines.citation(rel, start, end);
            if citation_anchors(&citation, call.method, path) {
                return OperationCitation::Selected(citation);
            }
        }
    }
    OperationCitation::SpanCap
}

/// Whether `text` starts with a raw-string prefix carrying `#` delimiters
/// (`r#"`, `br##"`, ...). Such paths are cut by the fail-closed comment
/// stripper and can never pass the operation anchor gate.
fn hashed_raw_string_prefix(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    if matches!(bytes.get(i), Some(b'b' | b'c')) {
        i += 1;
    }
    if bytes.get(i) != Some(&b'r') {
        return false;
    }
    i += 1;
    let mut hashes = 0usize;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    hashes > 0 && bytes.get(i) == Some(&b'"')
}

/// Whether `[start, end)` contains a hashed raw string (`r#"..."#`) or a raw
/// identifier (`r#type`) anywhere, not only as the first token: the anchor
/// gate's comment stripper cuts at `#`, so such a path can never anchor even
/// when nested in `concat!` or parentheses.
fn path_expr_unanchorable(source: &str, start: usize, end: usize) -> bool {
    let bytes = source.as_bytes();
    let mut i = start;
    while i < end {
        if hashed_raw_string_prefix(&source[i..]) {
            return true;
        }
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        if bytes[i] == b'r'
            && bytes.get(i + 1) == Some(&b'#')
            && bytes.get(i + 2).is_some_and(|byte| is_ident_start(*byte))
        {
            return true;
        }
        i = advance_char(source, i);
    }
    false
}

fn citation_anchors(citation: &Citation, method: Method, path: &str) -> bool {
    let stripped = strip_comments(&citation.snippet, true);
    operation_anchor_matches(&stripped, method.as_str(), path)
}

fn parse_fallback_call(
    source: &str,
    lines: &LineMap,
    rel: &str,
    dot_start: usize,
    open: usize,
    close: usize,
) -> Option<RouteCall> {
    let operation_citation =
        lines.citation(rel, lines.line_index(dot_start), lines.line_index(close));
    if !citation_anchors(&operation_citation, Method::Get, FALLBACK_PATH) {
        return None;
    }
    Some(RouteCall {
        method: Method::Get,
        path: FALLBACK_PATH.to_owned(),
        is_fallback: true,
        operation_citation,
        handler: parse_handler(source, open + 1, close),
    })
}

fn parse_simple_ident(source: &str, start: usize, end: usize) -> Option<String> {
    let start = skip_trivia_until(source, start, end);
    if start >= end || !is_ident_start(source.as_bytes()[start]) {
        return None;
    }
    let ident_end = scan_ident_end(source, start).min(end);
    let rest = skip_trivia_until(source, ident_end, end);
    (rest == end).then(|| source[start..ident_end].to_owned())
}

fn scan_method_router_vars(source: &str) -> HashMap<String, Vec<Method>> {
    let bytes = source.as_bytes();
    let mut vars = HashMap::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            if &source[i..end] == "let"
                && let Some((name, expr_start, expr_end)) = parse_let_binding(source, end)
            {
                let calls = parse_method_calls(source, expr_start, expr_end);
                if !calls.is_empty() {
                    let mut methods = Vec::new();
                    for call in calls {
                        if !methods.contains(&call.method) {
                            methods.push(call.method);
                        }
                    }
                    vars.insert(name, methods);
                }
                i = expr_end.saturating_add(1).max(end);
                continue;
            }
            i = end;
            continue;
        }
        i = advance_char(source, i);
    }
    vars
}

fn parse_let_binding(source: &str, let_end: usize) -> Option<(String, usize, usize)> {
    let bytes = source.as_bytes();
    let mut pos = skip_trivia_until(source, let_end, bytes.len());
    if pos >= bytes.len() || !is_ident_start(bytes[pos]) {
        return None;
    }
    let mut name_end = scan_ident_end(source, pos);
    if &source[pos..name_end] == "mut" {
        pos = skip_trivia_until(source, name_end, bytes.len());
        if pos >= bytes.len() || !is_ident_start(bytes[pos]) {
            return None;
        }
        name_end = scan_ident_end(source, pos);
    }
    let name = source[pos..name_end].to_owned();

    let mut k = name_end;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut eq_pos = None;
    while k < bytes.len() {
        if let Some(next) = skip_noncode_at(source, k) {
            k = next;
            continue;
        }
        if k >= bytes.len() {
            break;
        }
        match bytes[k] {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b';' if paren == 0 && bracket == 0 && brace == 0 => break,
            b'=' if paren == 0 && bracket == 0 && brace == 0 => {
                let prev = if k > 0 { bytes[k - 1] } else { 0 };
                let next = bytes.get(k + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>') && next != b'=' && next != b'>' {
                    eq_pos = Some(k);
                    break;
                }
            }
            _ => {}
        }
        k = advance_char(source, k);
    }
    let eq_pos = eq_pos?;
    let expr_start = eq_pos + 1;
    let mut m = expr_start;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut expr_end = bytes.len();
    while m < bytes.len() {
        if let Some(next) = skip_noncode_at(source, m) {
            m = next;
            continue;
        }
        if m >= bytes.len() {
            break;
        }
        match bytes[m] {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => {
                if brace == 0 {
                    expr_end = m;
                    break;
                }
                brace -= 1;
            }
            b';' if paren == 0 && bracket == 0 && brace == 0 => {
                expr_end = m;
                break;
            }
            _ => {}
        }
        m = advance_char(source, m);
    }
    Some((name, expr_start, expr_end))
}

fn parse_method_calls(source: &str, start: usize, end: usize) -> Vec<MethodCall> {
    let bytes = source.as_bytes();
    let mut calls = Vec::new();
    let mut i = start;
    let mut depth = 0usize;
    while i < end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        if i >= end {
            break;
        }
        match bytes[i] {
            b'(' => {
                depth += 1;
                i += 1;
                continue;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }
        if is_ident_start(bytes[i]) {
            let ident_end = scan_ident_end(source, i).min(end);
            let ident = &source[i..ident_end];
            if depth == 0
                && let Some(method) = routing_method(ident)
            {
                let after = skip_trivia_until(source, ident_end, end);
                if bytes.get(after) == Some(&b'(')
                    && let Some(close) = find_matching_delim(source, after, b'(', b')')
                    && close < end
                {
                    calls.push(MethodCall {
                        method,
                        handler: parse_handler(source, after + 1, close),
                        start: i,
                        end: close + 1,
                    });
                    i = close + 1;
                    continue;
                }
            }
            i = ident_end;
            continue;
        }
        i = advance_char(source, i);
    }
    calls
}

fn routing_method(name: &str) -> Option<Method> {
    match name {
        "get" => Some(Method::Get),
        "post" => Some(Method::Post),
        "put" => Some(Method::Put),
        "patch" => Some(Method::Patch),
        "delete" => Some(Method::Delete),
        "head" => Some(Method::Head),
        "options" => Some(Method::Options),
        _ => None,
    }
}

fn parse_handler(source: &str, start: usize, end: usize) -> HandlerRef {
    let bytes = source.as_bytes();
    let start = skip_trivia_until(source, start, end);
    if start >= end {
        return HandlerRef::Unknown;
    }
    if bytes[start] == b'|'
        || starts_with_keyword(source, start, end, "move")
        || starts_with_keyword(source, start, end, "async")
    {
        return HandlerRef::Inline(source[start..end].to_owned());
    }
    if !is_ident_start(bytes[start]) {
        return HandlerRef::Unknown;
    }
    let first_end = scan_ident_end(source, start).min(end);
    let mut last = source[start..first_end].to_owned();
    let mut pos = skip_trivia_until(source, first_end, end);
    loop {
        if pos + 1 < end && bytes[pos] == b':' && bytes[pos + 1] == b':' {
            let after = skip_trivia_until(source, pos + 2, end);
            if after < end && bytes[after] == b'<' {
                return HandlerRef::Function(last);
            }
            if after >= end || !is_ident_start(bytes[after]) {
                return HandlerRef::Unknown;
            }
            let ident_end = scan_ident_end(source, after).min(end);
            last = source[after..ident_end].to_owned();
            pos = skip_trivia_until(source, ident_end, end);
            continue;
        }
        break;
    }
    if skip_trivia_until(source, pos, end) == end && !last.is_empty() {
        return HandlerRef::Function(last);
    }
    HandlerRef::Unknown
}

pub(super) fn resolve_handler(
    files: &[FileData],
    fn_index: &HashMap<String, Vec<FnKey>>,
    current_file: usize,
    call: &RouteCall,
) -> (Transport, Citation, Vec<String>, bool) {
    if call.is_fallback {
        let citation = match &call.handler {
            HandlerRef::Function(name) => lookup_fn(files, fn_index, current_file, name)
                .map_or_else(
                    || call.operation_citation.clone(),
                    |(_, def)| def.citation.clone(),
                ),
            HandlerRef::Inline(_) | HandlerRef::Unknown => call.operation_citation.clone(),
        };
        let (seeds, unknown) = analyze_handler_seeds(files, fn_index, current_file, &call.handler);
        return (Transport::StaticFallback, citation, seeds, unknown);
    }
    match &call.handler {
        HandlerRef::Function(name) => {
            if let Some((file_idx, def)) = lookup_fn(files, fn_index, current_file, name) {
                let file = &files[file_idx];
                let code = &file.source[def.def_start..def.def_end];
                let (seeds, unknown) =
                    analyze_handler_seeds(files, fn_index, current_file, &call.handler);
                (
                    classify_transport(code),
                    def.citation.clone(),
                    seeds,
                    unknown,
                )
            } else {
                (
                    Transport::Http,
                    call.operation_citation.clone(),
                    Vec::new(),
                    true,
                )
            }
        }
        HandlerRef::Inline(code) => (
            classify_transport(code),
            call.operation_citation.clone(),
            Vec::new(),
            true,
        ),
        HandlerRef::Unknown => (
            Transport::Http,
            call.operation_citation.clone(),
            Vec::new(),
            true,
        ),
    }
}
