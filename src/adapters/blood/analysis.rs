//! Constant index folding, functions, layers, and `Route.of` dispatch scanning.

use super::*;

#[derive(Debug, Clone)]
pub(super) enum ConstValue {
    Lit(String),
    Expr(String),
}

pub(super) struct ConstIndex {
    pub(super) by_file: Vec<HashMap<String, ConstValue>>,
    pub(super) by_namespace: HashMap<String, HashMap<String, Option<ConstValue>>>,
    pub(super) global: HashMap<String, Option<ConstValue>>,
}

impl ConstIndex {
    pub(super) fn collect(files: &[ParsedFile]) -> Self {
        let mut by_file: Vec<HashMap<String, ConstValue>> = Vec::with_capacity(files.len());
        let mut by_namespace: HashMap<String, HashMap<String, Option<ConstValue>>> = HashMap::new();
        let mut global: HashMap<String, Option<ConstValue>> = HashMap::new();

        for file in files {
            let local = scan_file_consts(file);
            for (name, val) in &local {
                if let Some(ns) = &file.namespace {
                    insert_unique(
                        by_namespace.entry(ns.clone()).or_default(),
                        name.clone(),
                        val.clone(),
                    );
                }
                insert_unique(&mut global, name.clone(), val.clone());
            }
            by_file.push(local);
        }

        Self {
            by_file,
            by_namespace,
            global,
        }
    }

    pub(super) fn resolve_expr(
        &self,
        files: &[ParsedFile],
        file_idx: usize,
        expr: &str,
    ) -> Option<String> {
        let mut visiting = HashSet::new();
        self.fold_expr(files, file_idx, expr.trim(), &mut visiting, 0)
    }

    pub(super) fn fold_expr(
        &self,
        files: &[ParsedFile],
        file_idx: usize,
        expr: &str,
        visiting: &mut HashSet<String>,
        depth: usize,
    ) -> Option<String> {
        if depth > MAX_CONST_FOLD_DEPTH {
            return None;
        }
        let expr = expr.trim();
        if expr.is_empty() {
            return None;
        }
        // Single string literal (check before splitting on `+` so `"/a+b"` stays intact).
        if let Some(lit) = unquote_blood_literal(expr) {
            return Some(lit);
        }
        let parts = split_plus_outside_quotes(expr);
        if parts.len() > 1 {
            let mut out = String::new();
            for part in parts {
                let piece = self.fold_expr(files, file_idx, part, visiting, depth + 1)?;
                out.push_str(&piece);
            }
            return Some(out);
        }
        // Parenthesized expression.
        if expr.starts_with('(')
            && let Some(close) = find_matching(expr, 0, b'(', b')')
            && close + 1 == expr.len()
        {
            return self.fold_expr(files, file_idx, &expr[1..close], visiting, depth + 1);
        }
        // Identifier or dotted const name.
        let (path, end) = read_dotted_path(expr, 0)?;
        if end != expr.len() {
            return None;
        }
        if !visiting.insert(path.clone()) {
            return None; // cycle
        }
        let result = self
            .lookup_const(files, file_idx, &path)
            .and_then(|val| match val {
                ConstValue::Lit(s) => Some(s),
                ConstValue::Expr(inner) => {
                    self.fold_expr(files, file_idx, &inner, visiting, depth + 1)
                }
            });
        visiting.remove(&path);
        result
    }

    pub(super) fn lookup_const(
        &self,
        files: &[ParsedFile],
        file_idx: usize,
        path: &str,
    ) -> Option<ConstValue> {
        if let Some((ns, name)) = path.rsplit_once('.') {
            return self
                .by_namespace
                .get(ns)
                .and_then(|map| map.get(name))
                .and_then(Clone::clone);
        }
        if let Some(local) = self.by_file.get(file_idx).and_then(|m| m.get(path)) {
            return Some(local.clone());
        }
        if let Some(ns) = &files[file_idx].namespace
            && let Some(Some(val)) = self.by_namespace.get(ns).and_then(|m| m.get(path))
        {
            return Some(val.clone());
        }
        self.global.get(path).and_then(Clone::clone)
    }
}

pub(super) fn insert_unique(
    map: &mut HashMap<String, Option<ConstValue>>,
    key: String,
    val: ConstValue,
) {
    match map.get(&key) {
        None => {
            map.insert(key, Some(val));
        }
        Some(Some(existing)) => {
            let same = match (existing, &val) {
                (ConstValue::Lit(a), ConstValue::Lit(b)) => a == b,
                (ConstValue::Expr(a), ConstValue::Expr(b)) => a == b,
                _ => false,
            };
            if !same {
                map.insert(key, None); // ambiguous
            }
        }
        Some(None) => {}
    }
}

pub(super) fn split_plus_outside_quotes(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    let mut paren = 0usize;
    for (idx, byte) in bytes.iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                in_str = false;
            }
            continue;
        }
        match *byte {
            b'"' => in_str = true,
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'+' if paren == 0 => {
                parts.push(&text[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start <= text.len() {
        parts.push(&text[start..]);
    }
    parts
}

pub(super) fn unquote_blood_literal(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Some(inner) = raw.strip_prefix("r\"").and_then(|s| s.strip_suffix('"'))
        && !inner.contains('"')
    {
        return Some(inner.to_owned());
    }
    if let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        // Reject unescaped internal quotes (e.g. `"a" "b"`).
        let bytes = inner.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                return None;
            }
            i += 1;
        }
        return Some(decode_blood_string(inner));
    }
    None
}

pub(super) fn scan_file_consts(file: &ParsedFile) -> HashMap<String, ConstValue> {
    let mut out = HashMap::new();
    let code = &file.code;
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find("const") {
        let start = offset + rel;
        let end = start + "const".len();
        if is_word_boundary_before(code, start) && is_word_boundary_after(code, end) {
            let line_start = code[..start].rfind('\n').map_or(0, |p| p + 1);
            let prefix = code[line_start..start].trim();
            if prefix.is_empty() || prefix == "pub" || prefix == "priv" {
                let name_start = skip_ws(code, end);
                if let Some((name, after_name)) = read_ident(code, name_start) {
                    let mut pos = skip_ws(code, after_name);
                    if code.as_bytes().get(pos) == Some(&b':') {
                        pos = skip_ws(code, pos + 1);
                        while pos < code.len()
                            && !matches!(code.as_bytes()[pos], b'=' | b'\n' | b';')
                        {
                            pos += 1;
                        }
                    }
                    if code.as_bytes().get(pos) == Some(&b'=') {
                        let rhs_start = skip_ws(code, pos + 1);
                        if let Some((lit, after_lit)) = file.string_literal_at(rhs_start) {
                            let line_end = code[after_lit..]
                                .find('\n')
                                .map_or(code.len(), |p| after_lit + p);
                            if code[after_lit..line_end].trim().is_empty() {
                                out.insert(name.to_owned(), ConstValue::Lit(lit));
                                offset = after_lit;
                                continue;
                            }
                        }
                        let line_end = code[rhs_start..]
                            .find('\n')
                            .map_or(code.len(), |p| rhs_start + p);
                        let raw_rhs = file.scanned[rhs_start..line_end].trim();
                        if !raw_rhs.is_empty() {
                            out.insert(name.to_owned(), ConstValue::Expr(raw_rhs.to_owned()));
                        }
                    }
                }
            }
        }
        offset = start + 1;
    }
    out
}

#[derive(Debug, Clone)]
pub(super) struct FnDecl {
    pub(super) file_idx: usize,
    pub(super) name: String,
    pub(super) layer_service: Option<String>,
    pub(super) decl_start_line: usize,
    pub(super) decl_end_line: usize,
    pub(super) sig_start: usize,
    pub(super) sig_end: usize,
    pub(super) body_open: Option<usize>,
    pub(super) body_close: Option<usize>,
}

#[derive(Debug, Clone)]
pub(super) struct DispatchTarget {
    pub(super) file_idx: usize,
    pub(super) enum_name: String,
    pub(super) variant: String,
    pub(super) callees: Vec<String>,
    pub(super) arm_line: usize,
    pub(super) arm_end_line: usize,
    pub(super) arm_start: usize,
    pub(super) arm_end: usize,
    pub(super) is_delegation: bool,
}

pub(super) fn scan_functions_and_layers(file_idx: usize, file: &ParsedFile) -> Vec<FnDecl> {
    let mut fns = Vec::new();
    let code = &file.code;

    // Collect layer body ranges and their service interface name.
    let mut layer_ranges: Vec<(usize, usize, Option<String>)> = Vec::new();
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find("layer") {
        let start = offset + rel;
        let end = start + "layer".len();
        if is_word_boundary_before(code, start) && is_word_boundary_after(code, end) {
            let line_start = code[..start].rfind('\n').map_or(0, |p| p + 1);
            let prefix = code[line_start..start].trim();
            if (prefix.is_empty() || matches!(prefix, "pub" | "priv"))
                && let Some((body_open, body_close, service)) = parse_layer_header(code, end)
            {
                layer_ranges.push((body_open, body_close, service));
                offset = end;
                continue;
            }
        }
        offset = start + 1;
    }

    // Collect `fn` declarations across the file (including inside layers).
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find("fn") {
        let start = offset + rel;
        let end = start + "fn".len();
        if is_word_boundary_before(code, start) && is_word_boundary_after(code, end) {
            let line_start = code[..start].rfind('\n').map_or(0, |p| p + 1);
            let prefix = code[line_start..start].trim();
            if (prefix.is_empty() || matches!(prefix, "pub" | "priv"))
                && let Some(decl) = parse_fn_decl(file_idx, file, start, end, &layer_ranges)
            {
                fns.push(decl);
                offset = end;
                continue;
            }
        }
        offset = start + 1;
    }

    fns
}

pub(super) fn parse_layer_header(
    code: &str,
    after_kw: usize,
) -> Option<(usize, usize, Option<String>)> {
    let mut pos = skip_ws(code, after_kw);
    let (_layer_name, after_name) = read_dotted_path(code, pos)?;
    pos = skip_ws(code, after_name);

    // Optional constructor parameter list `(...)`.
    if code.as_bytes().get(pos) == Some(&b'(') {
        let close = find_matching(code, pos, b'(', b')')?;
        pos = skip_ws(code, close + 1);
    }

    // Optional `: ServiceInterface`.
    let service = if code.as_bytes().get(pos) == Some(&b':') {
        pos = skip_ws(code, pos + 1);
        let (svc_path, after_svc) = read_dotted_path(code, pos)?;
        pos = skip_ws(code, after_svc);
        // Strip optional generic args on interface.
        if code.as_bytes().get(pos) == Some(&b'<') {
            let close = find_matching(code, pos, b'<', b'>')?;
            pos = skip_ws(code, close + 1);
        }
        let simple = svc_path.rsplit('.').next().unwrap_or(&svc_path).to_owned();
        Some(simple)
    } else {
        None
    };

    // Skip optional `needs { ... }` / `fails { ... }` clauses before body `{`.
    let body_open = skip_effects_to_body_brace(code, pos)?;
    let body_close = find_matching(code, body_open, b'{', b'}')?;
    Some((body_open, body_close, service))
}

pub(super) fn skip_effects_to_body_brace(code: &str, mut pos: usize) -> Option<usize> {
    let bytes = code.as_bytes();
    loop {
        pos = skip_ws(code, pos);
        if pos >= bytes.len() {
            return None;
        }
        if bytes[pos] == b'{' {
            return Some(pos);
        }
        if let Some((word, end)) = read_ident(code, pos) {
            if matches!(word, "needs" | "fails" | "where") {
                pos = skip_ws(code, end);
                if bytes.get(pos) == Some(&b'{') {
                    let close = find_matching(code, pos, b'{', b'}')?;
                    pos = close + 1;
                    continue;
                }
            }
            pos = end;
            continue;
        }
        if bytes[pos] == b';' {
            return None;
        }
        pos += 1;
    }
}

pub(super) fn parse_fn_decl(
    file_idx: usize,
    file: &ParsedFile,
    kw_start: usize,
    after_kw: usize,
    layer_ranges: &[(usize, usize, Option<String>)],
) -> Option<FnDecl> {
    let code = &file.code;
    let bytes = code.as_bytes();
    let name_start = skip_ws(code, after_kw);
    let (raw_name, mut pos) = read_dotted_path(code, name_start)?;
    let name = raw_name.rsplit('.').next().unwrap_or(&raw_name).to_owned();

    pos = skip_ws(code, pos);
    if bytes.get(pos) == Some(&b'<') {
        let close = find_matching(code, pos, b'<', b'>')?;
        pos = skip_ws(code, close + 1);
    }
    if bytes.get(pos) != Some(&b'(') {
        return None;
    }
    let params_close = find_matching(code, pos, b'(', b')')?;
    pos = skip_ws(code, params_close + 1);

    // Walk return type / effects clauses up to `{` or newline (service method decl).
    let mut body_open = None;
    let mut body_close = None;
    let mut sig_end = params_close + 1;
    let mut scan = pos;
    let mut expecting_clause_brace = false;
    loop {
        let ws_end = skip_ws(code, scan);
        if ws_end >= bytes.len() {
            break;
        }
        // If we hit a newline without a trailing clause opener (`needs`, `fails`, `{`, `,`), stop.
        let saw_newline = code[scan..ws_end].contains('\n');
        if saw_newline && !expecting_clause_brace && bytes[ws_end] != b'{' {
            let trimmed_prev = code[..scan].trim_end();
            if !trimmed_prev.ends_with("->")
                && !trimmed_prev.ends_with(',')
                && !trimmed_prev.ends_with('{')
            {
                break;
            }
        }
        scan = ws_end;
        match bytes[scan] {
            b'{' => {
                if expecting_clause_brace {
                    let close = find_matching(code, scan, b'{', b'}')?;
                    sig_end = close + 1;
                    scan = close + 1;
                    expecting_clause_brace = false;
                } else {
                    body_open = Some(scan);
                    body_close = find_matching(code, scan, b'{', b'}');
                    sig_end = scan;
                    break;
                }
            }
            b'(' => {
                let close = find_matching(code, scan, b'(', b')')?;
                sig_end = close + 1;
                scan = close + 1;
            }
            b'<' => {
                let close = find_matching(code, scan, b'<', b'>')?;
                sig_end = close + 1;
                scan = close + 1;
            }
            b'[' => {
                let close = find_matching(code, scan, b'[', b']')?;
                sig_end = close + 1;
                scan = close + 1;
            }
            b';' | b'@' => break,
            _ => {
                if let Some((word, end)) = read_ident(code, scan) {
                    if matches!(word, "needs" | "fails") {
                        expecting_clause_brace = true;
                        sig_end = end;
                        scan = end;
                        continue;
                    }
                    sig_end = end;
                    scan = end;
                } else {
                    if bytes[scan] == b'-' && bytes.get(scan + 1) == Some(&b'>') {
                        sig_end = scan + 2;
                        scan += 2;
                        continue;
                    }
                    sig_end = scan + 1;
                    scan += 1;
                }
            }
        }
    }

    let decl_start_line = file.line_index(kw_start);
    let decl_end_line = file.line_index(sig_end.saturating_sub(1).max(kw_start));

    let layer_service = layer_ranges
        .iter()
        .filter(|(open, close, _)| kw_start > *open && kw_start < *close)
        .min_by_key(|(open, close, _)| close - open)
        .and_then(|(_, _, svc)| svc.clone());

    Some(FnDecl {
        file_idx,
        name,
        layer_service,
        decl_start_line,
        decl_end_line,
        sig_start: kw_start,
        sig_end,
        body_open,
        body_close,
    })
}

pub(super) fn scan_enum_dispatches(file_idx: usize, file: &ParsedFile) -> Vec<DispatchTarget> {
    let mut targets = Vec::new();
    let code = &file.code;
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find("match") {
        let start = offset + rel;
        let end = start + "match".len();
        if is_word_boundary_before(code, start) && is_word_boundary_after(code, end) {
            let expr_start = skip_ws(code, end);
            if let Some((path, after_path)) = read_dotted_path(code, expr_start)
                && let Some((enum_name, _)) = path.rsplit_once('.')
                && path.ends_with(".of")
            {
                let simple_enum = enum_name.rsplit('.').next().unwrap_or(enum_name);
                let after_ws = skip_ws(code, after_path);
                if code.as_bytes().get(after_ws) == Some(&b'(')
                    && let Some(arg_close) = find_matching(code, after_ws, b'(', b')')
                {
                    let brace_pos = skip_ws(code, arg_close + 1);
                    if code.as_bytes().get(brace_pos) == Some(&b'{')
                        && let Some(brace_close) = find_matching(code, brace_pos, b'{', b'}')
                    {
                        parse_match_arms(
                            file_idx,
                            file,
                            simple_enum,
                            brace_pos + 1,
                            brace_close,
                            &mut targets,
                        );
                        offset = brace_close + 1;
                        continue;
                    }
                }
            }
        }
        offset = start + 1;
    }
    targets
}

pub(super) fn parse_match_arms(
    file_idx: usize,
    file: &ParsedFile,
    enum_name: &str,
    start: usize,
    end: usize,
    out: &mut Vec<DispatchTarget>,
) {
    let code = &file.code;
    let bytes = code.as_bytes();
    let mut arm_starts: Vec<(usize, usize, Vec<String>)> = Vec::new();

    let mut pos = start;
    let mut depth_paren = 0usize;
    let mut depth_brace = 0usize;
    let mut depth_bracket = 0usize;
    let mut at_line_start = true;

    while pos < end {
        let b = bytes[pos];
        if at_line_start && depth_paren == 0 && depth_brace == 0 && depth_bracket == 0 {
            if b == b'.' {
                if let Some((variants, body_start)) = parse_arm_pattern(code, pos, end) {
                    arm_starts.push((pos, body_start, variants));
                    at_line_start = false;
                    pos = body_start;
                    continue;
                }
            } else if !b.is_ascii_whitespace() {
                at_line_start = false;
            }
        }
        match b {
            b'\n' => at_line_start = true,
            b'(' => depth_paren += 1,
            b')' => depth_paren = depth_paren.saturating_sub(1),
            b'{' => depth_brace += 1,
            b'}' => depth_brace = depth_brace.saturating_sub(1),
            b'[' => depth_bracket += 1,
            b']' => depth_bracket = depth_bracket.saturating_sub(1),
            _ => {}
        }
        pos += 1;
    }

    for (idx, (pat_start, body_start, variants)) in arm_starts.iter().enumerate() {
        let arm_end = arm_starts
            .get(idx + 1)
            .map_or(end, |(next_start, _, _)| *next_start);
        let body = &code[*body_start..arm_end];
        let is_delegation = body.contains("WorkerHandler.handle");
        let callees = extract_arm_callees(body);
        let arm_line = file.line_index(*pat_start);
        let arm_end_line = file.line_index(arm_end.saturating_sub(1).max(*pat_start));
        for variant in variants {
            out.push(DispatchTarget {
                file_idx,
                enum_name: enum_name.to_owned(),
                variant: variant.clone(),
                callees: callees.clone(),
                arm_line,
                arm_end_line,
                arm_start: *body_start,
                arm_end,
                is_delegation,
            });
        }
    }
}

pub(super) fn parse_arm_pattern(
    code: &str,
    start: usize,
    end: usize,
) -> Option<(Vec<String>, usize)> {
    let mut pos = start;
    let mut variants = Vec::new();
    loop {
        pos = skip_ws(code, pos);
        if pos >= end || code.as_bytes()[pos] != b'.' {
            return None;
        }
        let (variant, after_var) = read_ident(code, pos + 1)?;
        variants.push(variant.to_owned());
        pos = skip_ws(code, after_var);
        if code.as_bytes().get(pos) == Some(&b'|') {
            pos += 1;
            continue;
        }
        if code[pos..].starts_with("=>") {
            return Some((variants, pos + 2));
        }
        return None;
    }
}

pub(super) fn extract_arm_callees(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        if is_ident_start(bytes[pos]) && is_word_boundary_before(body, pos) {
            let Some((ident, end)) = read_ident(body, pos) else {
                pos += 1;
                continue;
            };
            let prev = skip_ws_back(body, pos);
            let is_member = prev > 0 && bytes[prev - 1] == b'.';
            let after = skip_ws(body, end);
            if !is_member
                && bytes.get(after) == Some(&b'(')
                && !matches!(
                    ident,
                    "if" | "match"
                        | "while"
                        | "for"
                        | "return"
                        | "refuse"
                        | "plain_err"
                        | "catch"
                        | "try"
                        | "fail"
                )
            {
                out.push(ident.to_owned());
            }
            pos = end;
            continue;
        }
        pos += 1;
    }
    out
}
