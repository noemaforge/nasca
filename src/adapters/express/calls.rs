//! Express route, mount, and path argument call scanning.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PathArg {
    Static { value: String, pos: usize },
    Dynamic { pos: usize },
    RegexUnsupported { pos: usize },
    Missing { pos: usize },
}

impl PathArg {
    pub(super) fn pos(&self) -> usize {
        match self {
            Self::Static { pos, .. }
            | Self::Dynamic { pos }
            | Self::RegexUnsupported { pos }
            | Self::Missing { pos } => *pos,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RouteMethod {
    One(Method),
    All,
}

#[derive(Debug, Clone)]
pub(super) struct RawRoute {
    pub(super) receiver: String,
    pub(super) method: RouteMethod,
    pub(super) path: PathArg,
    pub(super) call_start: usize,
    pub(super) method_dot: usize,
    pub(super) call_close: usize,
    pub(super) handler: Option<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Prefix {
    Static(String),
    Dynamic,
    Invalid,
    Unsupported,
}

/// One `use(...)` mount edge before cross-file resolution.
#[derive(Debug, Clone)]
pub(super) struct MountAttempt {
    pub(super) parent: String,
    pub(super) prefix: Prefix,
    pub(super) target: MountTarget,
}

/// The value expression passed to `use(prefix, target)`.
#[derive(Debug, Clone)]
pub(super) enum MountTarget {
    /// A bare identifier (`router`, `productRouter`, `imported`).
    Ident(String),
    /// A call whose callee is a bare identifier (`productRouter(deps)`).
    Call { callee: String },
    /// `require('./routes')` or `require('./routes').api` / `['api']`.
    Require {
        specifier: String,
        prop: Option<String>,
    },
    /// A member expression with a bare-identifier base (`ns.router`).
    Member { base: String, prop: String },
    /// Anything else; `router_ish` records whether the expression looks like a
    /// router by name or embeds a relative module literal.
    Unknown { router_ish: bool },
}

pub(super) struct CallScan {
    pub(super) routes: Vec<RawRoute>,
    pub(super) mounts: Vec<MountAttempt>,
    /// Synthetic receivers created for router chains whose receiver is the
    /// result of an inline `express.Router()` / `Router()` / `express()` call
    /// (`const r = express.Router().get(...)`, `return express.Router().get(...)`).
    pub(super) synthetic_routers: BTreeSet<String>,
}

pub(super) fn lex_literal_at(lex: &Lexed, pos: usize) -> Option<&JsString> {
    lex.strings.iter().find(|literal| literal.start == pos)
}

pub(super) fn lex_literal_any_at(lex: &Lexed, pos: usize) -> Option<&JsString> {
    lex_literal_at(lex, pos)
}

pub(super) fn regex_at(lex: &Lexed, pos: usize) -> Option<(usize, usize)> {
    lex.regexes.iter().copied().find(|(start, _)| *start == pos)
}

pub(super) fn parse_path_arg(lex: &Lexed, masked: &str, start: usize, end: usize) -> PathArg {
    let (s, e) = trim_range(&lex.no_comments, start, end);
    if s >= e {
        return PathArg::Missing { pos: s };
    }
    if let Some(literal) = lex_literal_any_at(lex, s) {
        if literal.end <= e && lex.no_comments[literal.end..e].trim().is_empty() {
            if let Some(value) = &literal.value {
                return PathArg::Static {
                    value: value.clone(),
                    pos: s,
                };
            }
            return PathArg::Dynamic { pos: s };
        }
        return PathArg::Dynamic { pos: s };
    }
    let _ = masked;
    if let Some((_, re_end)) = regex_at(lex, s)
        && re_end <= e
        && lex.no_comments[re_end..e].trim().is_empty()
    {
        return PathArg::RegexUnsupported { pos: s };
    }
    PathArg::Dynamic { pos: s }
}

pub(super) fn prefix_from_path_arg(arg: &PathArg) -> Prefix {
    match arg {
        PathArg::Static { value, .. } => {
            if is_valid_route_path(value) {
                Prefix::Static(value.clone())
            } else {
                Prefix::Invalid
            }
        }
        PathArg::Dynamic { .. } => Prefix::Dynamic,
        PathArg::RegexUnsupported { .. } => Prefix::Unsupported,
        PathArg::Missing { .. } => Prefix::Invalid,
    }
}

pub(super) fn receiver_ident(masked: &str, dot_pos: usize) -> Option<String> {
    let bytes = masked.as_bytes();
    let mut j = dot_pos;
    while j > 0 && bytes[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    if j == 0 || !is_js_ident_byte(bytes[j - 1]) {
        return None;
    }
    let end = j;
    while j > 0 && is_js_ident_byte(bytes[j - 1]) {
        j -= 1;
    }
    Some(masked[j..end].to_owned())
}

pub(super) fn relative_module_literal_in_range(lex: &Lexed, start: usize, end: usize) -> bool {
    lex.strings.iter().any(|literal| {
        literal.start >= start
            && literal.start < end
            && literal
                .value
                .as_deref()
                .is_some_and(|value| value.starts_with("./") || value.starts_with("../"))
    })
}

pub(super) fn route_method_from_ident(ident: &str) -> Option<RouteMethod> {
    match ident {
        "get" => Some(RouteMethod::One(Method::Get)),
        "post" => Some(RouteMethod::One(Method::Post)),
        "put" => Some(RouteMethod::One(Method::Put)),
        "patch" => Some(RouteMethod::One(Method::Patch)),
        "delete" => Some(RouteMethod::One(Method::Delete)),
        "head" => Some(RouteMethod::One(Method::Head)),
        "options" => Some(RouteMethod::One(Method::Options)),
        "all" => Some(RouteMethod::All),
        _ => None,
    }
}

pub(super) fn last_nonempty_arg(masked: &str, args: &[(usize, usize)]) -> Option<(usize, usize)> {
    args.iter().rev().find_map(|&(s, e)| {
        let (s, e) = trim_range(masked, s, e);
        (s < e).then_some((s, e))
    })
}

pub(super) fn scan_calls(file: &ScannedFile, analysis: &DeclAnalysis) -> CallScan {
    let masked = &file.lex.masked;
    let bytes = masked.as_bytes();
    let mut scan = CallScan {
        routes: Vec::new(),
        mounts: Vec::new(),
        synthetic_routers: BTreeSet::new(),
    };
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'.' {
            i += 1;
            continue;
        }
        let dot = i;
        let ident_start = skip_ws(masked, dot + 1);
        if ident_start >= bytes.len() || !is_js_ident_start(bytes[ident_start]) {
            i += 1;
            continue;
        }
        let mut ident_end = ident_start + 1;
        while ident_end < bytes.len() && is_js_ident_byte(bytes[ident_end]) {
            ident_end += 1;
        }
        let ident = &masked[ident_start..ident_end];
        let is_use = ident == "use";
        let route_method = route_method_from_ident(ident);
        let is_route = ident == "route";
        if !is_use && route_method.is_none() && !is_route {
            i = ident_end;
            continue;
        }
        let open = skip_ws(masked, ident_end);
        if bytes.get(open) != Some(&b'(') {
            i = ident_end;
            continue;
        }
        let Some(close) = find_matching_masked(masked, open, b'(', b')') else {
            i = ident_end;
            continue;
        };
        let receiver = receiver_ident(masked, dot);
        if is_use {
            if let Some(receiver) = receiver {
                parse_use_call(file, analysis, &receiver, open, close, &mut scan);
            }
            i = close + 1;
            continue;
        }
        // `express.Router().get(...)`: the dot follows a call, so there is no
        // bare receiver identifier; take the inline router chain instead.
        let inline_creation = if receiver.is_none() {
            call_callee_before(masked, dot).filter(|(_, last, base)| {
                analysis.router_ctors.contains(last)
                    || analysis.express_names.contains(last)
                    || base
                        .as_deref()
                        .is_some_and(|base| analysis.express_names.contains(base))
            })
        } else {
            None
        };
        let receiver = match receiver {
            Some(receiver)
                if matches!(
                    analysis.decls.get(&receiver),
                    Some(DeclKind::App | DeclKind::Router)
                ) =>
            {
                receiver
            }
            Some(receiver)
                if analysis.router_ctors.contains(&receiver)
                    || analysis.express_names.contains(&receiver) =>
            {
                // `express.Router().get(...)` / `Router().get(...)`: attribute
                // the chained calls to the variable the chain is assigned to,
                // to the enclosing factory return, or to a synthetic inline
                // router.
                let Some(synthetic) = inline_chain_receiver(masked, dot, &receiver) else {
                    i = close + 1;
                    continue;
                };
                scan.synthetic_routers.insert(synthetic.clone());
                synthetic
            }
            None if inline_creation.is_some() => {
                let (chain_start, _, _) = inline_creation.expect("filtered");
                let synthetic = synthetic_chain_name(masked, chain_start);
                scan.synthetic_routers.insert(synthetic.clone());
                synthetic
            }
            _ => {
                i = close + 1;
                continue;
            }
        };
        if is_route {
            let args = split_top_level_masked(masked, open + 1, close);
            let path = match args.first().copied() {
                Some((s, e)) => parse_path_arg(&file.lex, masked, s, e),
                None => PathArg::Missing { pos: close },
            };
            let mut chain_end = close + 1;
            let mut k = skip_ws(masked, close + 1);
            while bytes.get(k) == Some(&b'.') {
                let m_start = skip_ws(masked, k + 1);
                let Some((m_name, m_end)) = parse_ident_at(masked, m_start) else {
                    break;
                };
                let Some(method) = route_method_from_ident(&m_name) else {
                    break;
                };
                let m_open = skip_ws(masked, m_end);
                if bytes.get(m_open) != Some(&b'(') {
                    break;
                }
                let Some(m_close) = find_matching_masked(masked, m_open, b'(', b')') else {
                    break;
                };
                let method_args = split_top_level_masked(masked, m_open + 1, m_close);
                let handler = last_nonempty_arg(masked, &method_args);
                scan.routes.push(RawRoute {
                    receiver: receiver.clone(),
                    method,
                    path: path.clone(),
                    call_start: dot,
                    method_dot: k,
                    call_close: m_close,
                    handler,
                });
                chain_end = m_close + 1;
                k = skip_ws(masked, m_close + 1);
            }
            i = chain_end.max(close + 1);
            continue;
        }
        if let Some(method) = route_method {
            let args = split_top_level_masked(masked, open + 1, close);
            let path = match args.first().copied() {
                Some((s, e)) => parse_path_arg(&file.lex, masked, s, e),
                None => PathArg::Missing { pos: close },
            };
            let handler = if args.len() > 1 {
                last_nonempty_arg(masked, &args[1..])
            } else {
                None
            };
            scan.routes.push(RawRoute {
                receiver,
                method,
                path,
                call_start: dot,
                method_dot: dot,
                call_close: close,
                handler,
            });
        }
        i = close + 1;
    }
    scan
}

/// Name a chained call on an inline router creation.
///
/// For `const r = express.Router().get(...)` this returns `r`; for
/// `return express.Router().get(...)` it returns `@return:<chain start>`; and
/// for a standalone `express.Router().get(...)` it returns
/// `@inline:<chain start>`. The synthetic names are registered on the scan so
/// the resolver can treat them as router nodes.
pub(super) fn inline_chain_receiver(masked: &str, dot: usize, receiver: &str) -> Option<String> {
    let bytes = masked.as_bytes();
    let mut ident_end = dot;
    while ident_end > 0 && bytes[ident_end - 1].is_ascii_whitespace() {
        ident_end -= 1;
    }
    let ident_start = ident_end.checked_sub(receiver.len())?;
    let mut chain_start = ident_start;
    let mut before = ident_start;
    while before > 0 && bytes[before - 1].is_ascii_whitespace() {
        before -= 1;
    }
    if before > 0 && bytes[before - 1] == b'.' {
        let mut p = before - 1;
        while p > 0 && bytes[p - 1].is_ascii_whitespace() {
            p -= 1;
        }
        let end = p;
        while p > 0 && is_js_ident_byte(bytes[p - 1]) {
            p -= 1;
        }
        if p < end {
            chain_start = p;
        }
    }
    Some(synthetic_chain_name(masked, chain_start))
}

/// Name for the router created by an inline `express.Router()` / `Router()` /
/// `express()` chain starting at `chain_start`: the assigned variable, the
/// enclosing factory return (`@return:<start>`), or `@inline:<start>`.
pub(super) fn synthetic_chain_name(masked: &str, chain_start: usize) -> String {
    let bytes = masked.as_bytes();
    let mut q = chain_start;
    while q > 0 && bytes[q - 1].is_ascii_whitespace() {
        q -= 1;
    }
    if q > 0
        && bytes[q - 1] == b'='
        && (q < 2 || !matches!(bytes[q - 2], b'=' | b'!' | b'<' | b'>'))
        && let Some(name) = assignment_name_before(masked, q - 1)
    {
        return name;
    }
    let end = q;
    while q > 0 && is_js_ident_byte(bytes[q - 1]) {
        q -= 1;
    }
    if &masked[q..end] == "return" {
        format!("@return:{chain_start}")
    } else {
        format!("@inline:{chain_start}")
    }
}

/// Start of the callee chain of a call ending at `dot` (`.method(...)` on the
/// result of another call): for `express.Router().get(` it returns the start
/// of `express` and the last callee segment `Router`.
pub(super) fn call_callee_before(
    masked: &str,
    dot: usize,
) -> Option<(usize, String, Option<String>)> {
    let bytes = masked.as_bytes();
    let mut j = dot;
    while j > 0 && bytes[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    if j == 0 || bytes[j - 1] != b')' {
        return None;
    }
    let mut depth = 0i32;
    let mut k = j - 1;
    loop {
        match bytes[k] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        if k == 0 {
            return None;
        }
        k -= 1;
    }
    let mut seg_end = k;
    while seg_end > 0 && bytes[seg_end - 1].is_ascii_whitespace() {
        seg_end -= 1;
    }
    let mut p = seg_end;
    while p > 0 && is_js_ident_byte(bytes[p - 1]) {
        p -= 1;
    }
    if p == seg_end {
        return None;
    }
    let last = masked[p..seg_end].to_owned();
    let mut chain_start = p;
    let mut base = None;
    let mut q = p;
    loop {
        let mut r = q;
        while r > 0 && bytes[r - 1].is_ascii_whitespace() {
            r -= 1;
        }
        if r == 0 || bytes[r - 1] != b'.' {
            break;
        }
        let mut s = r - 1;
        while s > 0 && bytes[s - 1].is_ascii_whitespace() {
            s -= 1;
        }
        let end = s;
        while s > 0 && is_js_ident_byte(bytes[s - 1]) {
            s -= 1;
        }
        if s == end {
            break;
        }
        base = Some(masked[s..end].to_owned());
        chain_start = s;
        q = s;
    }
    Some((chain_start, last, base))
}

/// The identifier declared by the nearest `const`/`let`/`var` statement that
/// contains the assignment operator at `eq`.
pub(super) fn assignment_name_before(masked: &str, eq: usize) -> Option<String> {
    let bytes = masked.as_bytes();
    let stmt_start = masked[..eq]
        .rfind([';', '\n', '\r', '{', '}'])
        .map_or(0, |idx| idx + 1);
    let mut i = stmt_start;
    while i < eq {
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < eq && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        if matches!(&masked[start..i], "const" | "let" | "var") {
            let mut p = skip_ws(masked, i);
            if p < eq && is_js_ident_start(bytes[p]) {
                let name_start = p;
                p += 1;
                while p < eq && is_js_ident_byte(bytes[p]) {
                    p += 1;
                }
                return Some(masked[name_start..p].to_owned());
            }
        }
    }
    None
}

pub(super) fn parse_use_call(
    file: &ScannedFile,
    analysis: &DeclAnalysis,
    receiver: &str,
    open: usize,
    close: usize,
    scan: &mut CallScan,
) {
    let masked = &file.lex.masked;
    let args = split_top_level_masked(masked, open + 1, close);
    if args.is_empty() {
        return;
    }
    let (first_s, first_e) = trim_range(&file.lex.no_comments, args[0].0, args[0].1);
    let first_expr = trim_whitespace_slice(masked, first_s, first_e);
    let first_is_literal =
        lex_literal_any_at(&file.lex, first_s).is_some() || regex_at(&file.lex, first_s).is_some();
    // `app.use(prefix, router)` with a non-router first argument is a dynamic
    // mount prefix, not a middleware target.
    let first_is_dynamic_prefix = !first_is_literal
        && args.len() > 1
        && is_simple_js_ident(first_expr)
        && !routerish_name(first_expr)
        && !matches!(
            analysis.decls.get(first_expr),
            Some(DeclKind::App | DeclKind::Router | DeclKind::Import | DeclKind::Function)
        );
    let (prefix, target_start) = if first_is_literal {
        let path_arg = parse_path_arg(&file.lex, masked, first_s, first_e);
        (prefix_from_path_arg(&path_arg), 1)
    } else if first_is_dynamic_prefix {
        (Prefix::Dynamic, 1)
    } else {
        (Prefix::Static(String::new()), 0)
    };
    let mut target: Option<MountTarget> = None;
    for &(s, e) in args.iter().skip(target_start) {
        let (s, e) = trim_range(masked, s, e);
        if s >= e {
            continue;
        }
        target = Some(classify_mount_target(file, s, e));
    }
    if let Some(target) = target {
        scan.mounts.push(MountAttempt {
            parent: receiver.to_owned(),
            prefix,
            target,
        });
    }
}

pub(super) fn classify_mount_target(file: &ScannedFile, start: usize, end: usize) -> MountTarget {
    let masked = &file.lex.masked;
    let bytes = masked.as_bytes();
    let expr = trim_whitespace_slice(masked, start, end);
    if is_simple_js_ident(expr) {
        return MountTarget::Ident(expr.to_owned());
    }
    if starts_with_keyword(masked, start, "require") {
        let open = skip_ws(masked, start + "require".len());
        if bytes.get(open) == Some(&b'(')
            && let lit_pos = skip_ws(&file.lex.no_comments, open + 1)
            && let Some(literal) = lex_string_at(&file.lex, lit_pos)
            && let Some(value) = literal.value.as_deref()
            && (value.starts_with("./") || value.starts_with("../"))
            && let Some(close) = find_matching_masked(masked, open, b'(', b')')
        {
            // `require('./routes').api` / `require('./routes')['api']` mount
            // that named export; a bare require mounts the default export.
            let mut after = skip_ws(masked, close + 1);
            let mut prop: Option<String> = None;
            if bytes.get(after) == Some(&b'.') {
                match parse_ident_at(masked, skip_ws(masked, after + 1)) {
                    Some((name, end)) => {
                        prop = Some(name);
                        after = end;
                    }
                    None => return MountTarget::Unknown { router_ish: true },
                }
            } else if bytes.get(after) == Some(&b'[') {
                let bracket_end = find_matching_masked(masked, after, b'[', b']');
                let lit_pos = skip_ws(&file.lex.no_comments, after + 1);
                match bracket_end
                    .zip(lex_string_at(&file.lex, lit_pos))
                    .and_then(|(_, literal)| literal.value.clone())
                {
                    Some(name) => {
                        prop = Some(name);
                        after = bracket_end.unwrap_or(after);
                    }
                    None => return MountTarget::Unknown { router_ish: true },
                }
            }
            // A trailing `(...)` calls the export (factory); resolution of the
            // named/default export handles that.
            let _ = after;
            return MountTarget::Require {
                specifier: value.to_owned(),
                prop,
            };
        }
        return MountTarget::Unknown { router_ish: false };
    }
    if let Some((callee, callee_end)) = parse_ident_at(masked, start) {
        let after = skip_ws(masked, callee_end);
        if bytes.get(after) == Some(&b'(') {
            return MountTarget::Call { callee };
        }
        if bytes.get(after) == Some(&b'.')
            && let Some((prop, prop_end)) = parse_ident_at(masked, skip_ws(masked, after + 1))
            && skip_ws(masked, prop_end) == end
        {
            return MountTarget::Member { base: callee, prop };
        }
    }
    let lower = expr.to_ascii_lowercase();
    let router_ish = relative_module_literal_in_range(&file.lex, start, end)
        || lower.contains("router")
        || lower.contains("routes");
    MountTarget::Unknown { router_ish }
}

pub(super) fn combine_prefix(parent: &Prefix, edge: &Prefix) -> Option<Prefix> {
    if matches!(parent, Prefix::Dynamic) || matches!(edge, Prefix::Dynamic) {
        return Some(Prefix::Dynamic);
    }
    if matches!(parent, Prefix::Invalid) || matches!(edge, Prefix::Invalid) {
        return Some(Prefix::Invalid);
    }
    if matches!(parent, Prefix::Unsupported) || matches!(edge, Prefix::Unsupported) {
        return Some(Prefix::Unsupported);
    }
    let (Prefix::Static(a), Prefix::Static(b)) = (parent, edge) else {
        return None;
    };
    let joined = if b.is_empty() {
        a.clone()
    } else if a.is_empty() {
        b.clone()
    } else {
        join_route_paths(a, b)
    };
    if joined.len() > 256 {
        return None;
    }
    Some(Prefix::Static(joined))
}

pub(super) fn join_route_paths(prefix: &str, path: &str) -> String {
    if path.is_empty() {
        return prefix.to_owned();
    }
    if prefix.is_empty() || prefix == "/" {
        return path.to_owned();
    }
    let base = prefix.trim_end_matches('/');
    if path == "/" {
        format!("{base}/")
    } else if path.starts_with('/') {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
    }
}
