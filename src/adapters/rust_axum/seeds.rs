//! Handler signature and root-local schema seed analysis.

use super::*;

// ---------------------------------------------------------------------------
// Handler schema seeds (issue #90)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct SeedAnalysis {
    seeds: BTreeSet<String>,
    unknown: bool,
}

pub(super) struct SeedContext<'a> {
    pub(super) files: &'a [FileData],
    pub(super) fn_index: &'a HashMap<String, Vec<FnKey>>,
    root_file: usize,
    /// Function definitions fully analyzed in this route's seed analysis.
    pub(super) analyzed: RefCell<HashSet<(usize, usize)>>,
}

pub(super) fn analyze_handler_seeds(
    files: &[FileData],
    fn_index: &HashMap<String, Vec<FnKey>>,
    current_file: usize,
    handler: &HandlerRef,
) -> (Vec<String>, bool) {
    let HandlerRef::Function(name) = handler else {
        return (Vec::new(), true);
    };
    let Some((file_idx, def)) = lookup_fn(files, fn_index, current_file, name) else {
        return (Vec::new(), true);
    };
    let mut analysis = SeedAnalysis::default();
    let mut visited = HashSet::new();
    let ctx = SeedContext {
        files,
        fn_index,
        root_file: file_idx,
        analyzed: RefCell::new(HashSet::new()),
    };
    analyze_fn_seeds(&ctx, file_idx, def, 0, &mut visited, &mut analysis);
    (analysis.seeds.into_iter().collect(), analysis.unknown)
}

pub(super) fn resolve_fn_key<'a>(
    files: &'a [FileData],
    fn_index: &HashMap<String, Vec<FnKey>>,
    current_file: usize,
    name: &str,
) -> Option<(usize, &'a FnDef)> {
    lookup_fn(files, fn_index, current_file, name)
}

fn analyze_fn_seeds(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    def: &FnDef,
    depth: usize,
    visited: &mut HashSet<(usize, usize)>,
    out: &mut SeedAnalysis,
) {
    if depth > 4 || !visited.insert((file_idx, def.def_start)) {
        return;
    }
    let files = ctx.files;
    let fn_index = ctx.fn_index;
    let root_file = ctx.root_file;
    let source = &files[file_idx].source;
    let signature = strip_comments(&source[def.def_start..def.sig_end], true);
    let seeds_before = out.seeds.len();
    let inspection =
        parse_signature_seeds(&signature, depth == 0, &mut out.seeds, &mut out.unknown);
    let body = &source[def.sig_end + 1..def.def_end.saturating_sub(1)];

    // One level of source aware callee analysis: direct helper functions
    // contribute their signature seeds and root-level local type annotations,
    // but do not recurse arbitrarily through the call graph. This runs before
    // body/local resolution so helper seeds and unknown flags are available to
    // the caller's body inspection.
    if depth == 0 {
        for callee in scan_body_callee_names(body) {
            if let Some((callee_file, callee_def)) =
                resolve_fn_key(files, fn_index, file_idx, &callee)
            {
                analyze_fn_seeds(ctx, callee_file, callee_def, depth + 1, visited, out);
            }
        }
    }

    // Body inspection is needed for `impl Trait` / `Response` returns, and for
    // same-file direct callees whose signature did not yield schema seeds
    // themselves (for example a JSON-RPC helper whose body parses a named
    // request type).
    let scan_body = inspection.is_some()
        || (depth > 0 && file_idx == root_file && out.seeds.len() == seeds_before);
    let locals = if scan_body {
        scan_body_root_locals(ctx, file_idx, body, &mut out.seeds)
    } else {
        BodyLocals::default()
    };

    if let Some(inspection) = inspection
        && body_response_is_opaque(ctx, file_idx, body, inspection, &locals, &mut out.seeds)
    {
        out.unknown = true;
    }
    ctx.analyzed.borrow_mut().insert((file_idx, def.def_start));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BodyInspection {
    Impl,
    Response,
}

#[derive(Default, Clone)]
pub(super) struct BodyLocals {
    annotated: HashSet<String>,
    pub(super) resolved: HashSet<String>,
}

/// Parse a Rust function signature (comments stripped) for handler schema
/// seeds. Returns which body inspection policy the return type requires.
pub(super) fn parse_signature_seeds(
    signature: &str,
    include_params: bool,
    seeds: &mut BTreeSet<String>,
    unknown: &mut bool,
) -> Option<BodyInspection> {
    let bytes = signature.as_bytes();
    let Some(fn_pos) = find_keyword(signature, "fn") else {
        *unknown = true;
        return None;
    };
    let mut i = skip_ws_bytes(bytes, fn_pos + 2);
    let name_start = i;
    i = scan_ident_end(signature, i);
    if i == name_start {
        *unknown = true;
        return None;
    }
    i = skip_ws_bytes(bytes, i);
    if bytes.get(i) == Some(&b'<') {
        let Some(end) = find_matching_angle(signature, i) else {
            *unknown = true;
            return None;
        };
        i = end + 1;
    }
    i = skip_ws_bytes(bytes, i);
    if bytes.get(i) != Some(&b'(') {
        *unknown = true;
        return None;
    }
    let Some(close) = find_matching_delim(signature, i, b'(', b')') else {
        *unknown = true;
        return None;
    };
    let params_text = &signature[i + 1..close];
    if include_params {
        for part in split_top_level(params_text, ',') {
            let part = part.trim();
            if part.is_empty()
                || part == "self"
                || part == "&self"
                || part == "mut self"
                || part == "&mut self"
            {
                continue;
            }
            if let Some(colon) = find_top_level_single_colon(part) {
                let type_text = part[colon + 1..].trim();
                collect_type_seeds(type_text, seeds);
            }
        }
    }
    let after = signature[close + 1..].trim_start();
    let ret = after.strip_prefix("->")?;
    let ret = strip_where_clause(ret.trim());
    if ret.trim().is_empty() {
        return None;
    }
    let trimmed = ret.trim();
    if trimmed.starts_with("impl ") || trimmed.starts_with("impl\t") {
        // Ignore the trait name (`IntoResponse` is not a schema); the body
        // inspection decides whether the concrete response exposes a named
        // schema type or is unresolved.
        return Some(BodyInspection::Impl);
    }
    if return_is_response_type(trimmed) {
        return Some(BodyInspection::Response);
    }
    collect_type_seeds(trimmed, seeds);
    None
}

/// Whether a return type is a concrete `Response` (including through
/// `Result`/`Option`/wrapper generics such as `Result<Response, ApiError>`).
fn return_is_response_type(text: &str) -> bool {
    let text = strip_reference(text.trim()).trim();
    if let Some((base, args)) = split_generic(text) {
        let base_name = base.rsplit("::").next().unwrap_or(base).trim();
        return match base_name {
            "Result" | "Option" | "Box" | "Arc" | "Cow" => split_top_level(args, ',')
                .first()
                .copied()
                .is_some_and(return_is_response_type),
            _ => false,
        };
    }
    let base = text.rsplit("::").next().unwrap_or(text).trim();
    base == "Response"
}

fn find_keyword(text: &str, keyword: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(text, i) {
            i = next;
            continue;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(text, i);
            if &text[i..end] == keyword {
                return Some(i);
            }
            i = end;
            continue;
        }
        i = advance_char(text, i);
    }
    None
}

pub(super) fn skip_ws_bytes(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

pub(super) fn find_matching_angle(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open) != Some(&b'<') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(text, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'<' => depth += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i = advance_char(text, i);
    }
    None
}

fn find_top_level_single_colon(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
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
            b'<' | b'(' | b'[' | b'{' => depth += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => depth -= 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if depth == 0
                && bytes.get(i + 1) != Some(&b':')
                && (i == 0 || bytes[i - 1] != b':') =>
            {
                return Some(i);
            }
            _ => {}
        }
        i = advance_char(text, i);
    }
    None
}

fn strip_where_clause(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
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
            b'<' | b'(' | b'[' | b'{' => depth += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => depth -= 1,
            b')' | b']' | b'}' => depth -= 1,
            _ if depth == 0 && is_ident_start(bytes[i]) => {
                let end = scan_ident_end(text, i);
                if &text[i..end] == "where" {
                    return &text[..i];
                }
                i = end;
                continue;
            }
            _ => {}
        }
        i = advance_char(text, i);
    }
    text
}

pub(super) const NON_SCHEMA_TYPE_NAMES: &[&str] = &[
    "String",
    "str",
    "char",
    "bool",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "usize",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "isize",
    "f32",
    "f64",
    "Value",
    "Object",
    "Null",
    "Unit",
    "StatusCode",
    "Response",
    "Request",
    "HeaderMap",
    "HeaderValue",
    "Bytes",
    "Body",
    "WebSocketUpgrade",
    "WebSocket",
    "ConnectInfo",
    "SocketAddr",
    "IpAddr",
    "Ipv4Addr",
    "Ipv6Addr",
    "PathBuf",
    "Path",
    "Uuid",
    "Url",
    "DateTime",
    "NaiveDate",
    "NaiveDateTime",
    "NaiveTime",
    "Duration",
    "Infallible",
    "Error",
    "Self",
    "T",
];

/// Collect named schema type seeds from one handler type spelling.
pub(super) fn collect_type_seeds(text: &str, seeds: &mut BTreeSet<String>) {
    let text = strip_reference(text.trim()).trim();
    if text.is_empty() || text == "()" || text == "_" {
        return;
    }
    if text.starts_with("impl ")
        || text.starts_with("impl\t")
        || text.starts_with("dyn ")
        || text.starts_with("for<")
    {
        // Opaque parameter types (for example `path: impl AsRef<Path>`) do
        // not expose a response schema; ignore them here. The handler return
        // type's `impl Trait` is handled separately in `parse_signature_seeds`.
        return;
    }
    if text.starts_with('(') && text.ends_with(')') {
        let inner = &text[1..text.len() - 1];
        if inner.trim().is_empty() {
            return;
        }
        for part in split_top_level(inner, ',') {
            if !part.is_empty() {
                collect_type_seeds(part, seeds);
            }
        }
        return;
    }
    if let Some(rest) = text.strip_prefix('[')
        && let Some(inner) = rest.strip_suffix(']')
    {
        let item = split_top_level(inner, ';')
            .first()
            .copied()
            .unwrap_or(inner);
        collect_type_seeds(item, seeds);
        return;
    }
    if let Some((base, args)) = split_generic(text) {
        let base_name = base.rsplit("::").next().unwrap_or(base).trim();
        match base_name {
            // `State<T>` is application state, never a request/response schema.
            "State" => return,
            "Json" | "Query" | "Path" | "Extension" => {
                for arg in split_top_level(args, ',') {
                    if !arg.is_empty() {
                        collect_type_seeds(arg, seeds);
                    }
                }
                return;
            }
            "Result" => {
                if let Some(ok) = split_top_level(args, ',').first().copied() {
                    collect_type_seeds(ok, seeds);
                }
                return;
            }
            "Option" | "Box" | "Arc" | "Rc" | "Cell" | "RefCell" | "Mutex" | "RwLock" | "Pin"
            | "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "LinkedList" | "BinaryHeap"
            | "ArrayVec" | "HashMap" | "BTreeMap" | "IndexMap" | "Map" | "Cow" => {
                for arg in split_top_level(args, ',') {
                    if arg.trim().is_empty() || arg.trim_start().starts_with('\'') {
                        continue;
                    }
                    collect_type_seeds(arg, seeds);
                }
                return;
            }
            // Transport/stream wrappers never carry JSON schema types.
            "Sse" | "Stream" | "Future" | "IntoResponse" => return,
            "DateTime" | "NaiveDate" | "NaiveDateTime" | "NaiveTime" | "PhantomData" => return,
            "Response" | "Request" | "StatusCode" | "HeaderMap" | "HeaderValue" | "Bytes"
            | "Body" | "ConnectInfo" | "WebSocketUpgrade" | "WebSocket" => return,
            _ => {
                if !NON_SCHEMA_TYPE_NAMES.contains(&base_name) && !base_name.is_empty() {
                    seeds.insert(base_name.to_owned());
                }
                for arg in split_top_level(args, ',') {
                    if arg.trim().is_empty() || arg.trim_start().starts_with('\'') {
                        continue;
                    }
                    collect_type_seeds(arg, seeds);
                }
                return;
            }
        }
    }
    let base = text.rsplit("::").next().unwrap_or(text).trim();
    if base.is_empty()
        || base == "_"
        || base.starts_with('\'')
        || base.starts_with('&')
        || NON_SCHEMA_TYPE_NAMES.contains(&base)
        || matches!(base, "Ok" | "Err" | "None" | "Some" | "true" | "false")
        || !base.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
    {
        return;
    }
    seeds.insert(base.to_owned());
}

/// Scan a function body's root-level (brace depth 0) `let` bindings for type
/// annotations and resolvable local variable names.
fn scan_body_root_locals(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    body: &str,
    seeds: &mut BTreeSet<String>,
) -> BodyLocals {
    let mut locals = BodyLocals::default();
    let bytes = body.as_bytes();
    let mut i = 0usize;
    let mut depth = 0isize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(body, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
                continue;
            }
            b'}' => {
                depth -= 1;
                i += 1;
                continue;
            }
            _ => {}
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(body, i);
            if &body[i..end] == "let"
                && let Some(binding) = parse_root_let_binding(body, end)
            {
                if let Some(name) = binding.var {
                    if let Some(annotation) = binding.annotation {
                        // Type annotations seed schemas only at the handler
                        // function's root level (depth 0).
                        if depth == 0 {
                            let cleaned = strip_comments(&annotation, true);
                            collect_type_seeds(&cleaned, seeds);
                            locals.annotated.insert(name.clone());
                            locals.resolved.insert(name);
                        }
                    } else if let Some(initializer) = binding.initializer
                        && initializer_is_resolved(ctx, file_idx, &initializer, &locals, seeds)
                    {
                        locals.resolved.insert(name);
                    }
                }
                i = binding.end;
                continue;
            }
            i = end;
            continue;
        }
        i = advance_char(body, i);
    }
    locals
}

struct LetBinding {
    var: Option<String>,
    annotation: Option<String>,
    initializer: Option<String>,
    end: usize,
}

/// Parse one root-level `let` binding starting just after the `let` keyword.
fn parse_root_let_binding(body: &str, from: usize) -> Option<LetBinding> {
    let bytes = body.as_bytes();
    let mut i = from;
    let mut depth = 0isize;
    let mut colon = None;
    let mut eq = None;
    let mut semi = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(body, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if depth == 0
                && colon.is_none()
                && eq.is_none()
                && bytes.get(i + 1) != Some(&b':')
                && (i == 0 || bytes[i - 1] != b':') =>
            {
                colon = Some(i);
            }
            b'=' if depth == 0
                && eq.is_none()
                && bytes.get(i + 1) != Some(&b'=')
                && (i == 0 || !matches!(bytes[i - 1], b'=' | b'!' | b'<' | b'>' | b':')) =>
            {
                eq = Some(i);
            }
            b';' if depth == 0 => {
                semi = Some(i);
                break;
            }
            _ => {}
        }
        i = advance_char(body, i);
    }
    let eq_or_semi = eq.or(semi).unwrap_or(bytes.len());
    let pattern_end = colon.unwrap_or(eq_or_semi).min(eq_or_semi);
    let pattern = body[from..pattern_end].trim();
    let var = {
        let trimmed = pattern.trim_start_matches("mut ").trim();
        if !trimmed.is_empty()
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            Some(trimmed.to_owned())
        } else {
            None
        }
    };
    let annotation = colon.and_then(|colon| {
        let end = eq_or_semi.max(colon + 1);
        let text = body[colon + 1..end].trim();
        (!text.is_empty()).then(|| text.to_owned())
    });
    let initializer = eq.and_then(|eq| {
        let end = semi.unwrap_or(bytes.len());
        let text = body[eq + 1..end].trim();
        (!text.is_empty()).then(|| text.to_owned())
    });
    let end = semi.map_or(i, |semi| semi + 1);
    Some(LetBinding {
        var,
        annotation,
        initializer,
        end,
    })
}

/// Whether an unannotated `let` initializer is resolvable without guessing:
/// a literal/struct literal, a call to a resolved repository function, or a
/// previously resolved local.
fn initializer_is_resolved(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    initializer: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let cleaned = strip_comments(initializer, true);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_json_macro(trimmed)
        || is_literal_expression(trimmed)
        || struct_literal_type_path(trimmed).is_some_and(|path| {
            collect_type_seeds(path, seeds);
            true
        })
    {
        return true;
    }
    if let Some((path, rest)) = leading_path(trimmed)
        && rest.trim().is_empty()
    {
        let last = last_path_segment(path);
        if locals.resolved.contains(last) {
            return true;
        }
    }
    // A local inferred from a call to a resolved repository function (for
    // example `let roster = ... load_replay_roster(...) ...;`) is safe: the
    // direct-callee pass has already collected that function's seeds.
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(trimmed, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(trimmed, i);
            let name = &trimmed[i..end];
            let mut j = skip_ws_bytes(bytes, end);
            if trimmed[j..].starts_with("::<")
                && let Some(angle_close) = find_matching_angle(trimmed, j + 2)
            {
                j = skip_ws_bytes(bytes, angle_close + 1);
            }
            if bytes.get(j) == Some(&b'(')
                && let Some((callee_file, callee_def)) =
                    lookup_fn(ctx.files, ctx.fn_index, file_idx, name)
                && ctx
                    .analyzed
                    .borrow()
                    .contains(&(callee_file, callee_def.def_start))
            {
                return true;
            }
            i = end;
            continue;
        }
        i = advance_char(trimmed, i);
    }
    // Recognize serializer calls (`serde_json::to_string(&Foo { .. })`) and
    // known no-schema constructors (`Body::from_stream(...)`) used to build
    // response bodies.
    if let Some((path, rest)) = leading_path(trimmed) {
        let rest_trimmed = rest.trim_start();
        if rest_trimmed.starts_with('(')
            && let Some(close) =
                find_matching_delim(trimmed, trimmed.len() - rest_trimmed.len(), b'(', b')')
        {
            let args = &trimmed[trimmed.len() - rest_trimmed.len() + 1..close];
            let last = last_path_segment(path);
            if is_serialization_path(path, last) {
                return split_top_level(args, ',')
                    .into_iter()
                    .filter(|arg| !arg.trim().is_empty())
                    .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds));
            }
            if non_schema_constructor_path(path, last) {
                return true;
            }
        }
    }
    // Serializer calls with postfix methods (`.unwrap()`, `.expect(...)`): look
    // for the leading serializer path inside the initializer.
    scan_serialization_call(ctx, file_idx, trimmed, locals, seeds) == Some(true)
}

pub(super) fn is_json_macro(text: &str) -> bool {
    let Some((path, rest)) = leading_path(text) else {
        return false;
    };
    if last_path_segment(path) != "json" {
        return false;
    }
    let rest = rest.trim_start();
    let Some(after_bang) = rest.strip_prefix('!') else {
        return false;
    };
    after_bang.trim_start().starts_with(['(', '[', '{'])
}

pub(super) fn is_literal_expression(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('"')
        || trimmed.starts_with("r\"")
        || trimmed.starts_with("r#")
        || trimmed.starts_with("b\"")
        || trimmed.starts_with('[')
    {
        return true;
    }
    if trimmed == "true" || trimmed == "false" {
        return true;
    }
    let bytes = trimmed.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_digit)
        || (matches!(bytes.first(), Some(b'-' | b'+'))
            && bytes.get(1).is_some_and(u8::is_ascii_digit))
}

/// Parse a leading Rust path (`foo::Bar`), returning the path text and the
/// remaining source after it.
pub(super) fn leading_path(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    if text.starts_with("::") {
        i = 2;
    }
    let start = i;
    let mut end = 0usize;
    loop {
        i = skip_ws_bytes(bytes, i);
        if i >= bytes.len() || !is_ident_start(bytes[i]) {
            break;
        }
        let ident_end = scan_ident_end(text, i);
        end = ident_end;
        i = skip_ws_bytes(bytes, ident_end);
        if text[i..].starts_with("::") {
            i += 2;
            continue;
        }
        break;
    }
    if end <= start {
        return None;
    }
    Some((text[start..end].trim(), &text[i..]))
}

pub(super) fn last_path_segment(path: &str) -> &str {
    path.trim()
        .trim_matches(':')
        .rsplit("::")
        .next()
        .unwrap_or("")
        .trim()
}

pub(super) fn struct_literal_type_path(text: &str) -> Option<&str> {
    let (path, rest) = leading_path(text)?;
    if rest.trim_start().starts_with('{') && !path.is_empty() {
        Some(path)
    } else {
        None
    }
}
