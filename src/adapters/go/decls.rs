//! Go import, function, variable, binding, assignment, and call scanners.

use super::*;

// ---------------------------------------------------------------------------
// Imports, functions, variables, bindings
// ---------------------------------------------------------------------------

pub(super) fn scan_imports(lex: &crate::io::go_lex::GoLexed) -> BTreeMap<String, String> {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut imports = BTreeMap::new();
    let mut i = 0usize;
    while i < masked.len() {
        if !bytes[i..].starts_with(b"import") {
            i += 1;
            continue;
        }
        let after = i + "import".len();
        if masked[..i]
            .chars()
            .next_back()
            .is_some_and(is_go_ident_char)
            || masked[after..].chars().next().is_some_and(is_go_ident_char)
        {
            i = after;
            continue;
        }
        let mut cursor = skip_ws(masked, after);
        let end = if masked.as_bytes().get(cursor) == Some(&b'(') {
            let close = matching_delim(masked, cursor, b'(', b')').unwrap_or(masked.len());
            cursor += 1;
            close
        } else {
            expression_end(masked, cursor)
        };
        for span in &lex.strings {
            if span.start < cursor || span.start >= end || span.quote != b'"' {
                continue;
            }
            let path = span.content(&lex.no_comments);
            let entry_start = masked[..span.start]
                .rfind(['\n', ';', '(', '\t'])
                .map_or(cursor, |pos| pos + 1);
            let alias_text = masked[entry_start..span.start]
                .trim()
                .trim_end_matches('=')
                .trim();
            let alias_text = alias_text
                .strip_prefix("import")
                .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
                .map_or(alias_text, str::trim);
            let alias = if alias_text.is_empty() {
                default_import_alias(path)
            } else {
                alias_text.to_owned()
            };
            imports
                .entry(alias.clone())
                .or_insert_with(|| path.to_owned());
            if alias == "." {
                imports.insert(
                    path.rsplit('/').next().unwrap_or(path).to_owned(),
                    path.to_owned(),
                );
            }
        }
        i = end.saturating_add(1);
    }
    imports
}

fn default_import_alias(path: &str) -> String {
    let mut segments = path.split('/').rev();
    let last = segments.next().unwrap_or(path);
    if last.len() > 1
        && last.starts_with('v')
        && last[1..].bytes().all(|byte| byte.is_ascii_digit())
        && let Some(previous) = segments.next()
    {
        return previous.to_owned();
    }
    last.to_owned()
}

pub(super) fn scan_funcs(masked: &str, file: usize) -> Vec<FuncDecl> {
    let bytes = masked.as_bytes();
    let mut funcs = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !bytes[i..].starts_with(b"func") {
            i += 1;
            continue;
        }
        let after = i + "func".len();
        if masked[..i]
            .chars()
            .next_back()
            .is_some_and(is_go_ident_char)
            || masked[after..].chars().next().is_some_and(is_go_ident_char)
        {
            i = after;
            continue;
        }
        if let Some(func) = parse_func_decl(masked, i, file) {
            // Keep scanning inside the body: nested func literals (chi Route
            // closures) declare the router parameters routes use.
            i = func
                .body_open
                .map_or(func.signature_end.max(i + 4), |open| open + 1);
            funcs.push(func);
        } else {
            i = after;
        }
    }
    funcs
}

fn parse_func_decl(masked: &str, start: usize, file: usize) -> Option<FuncDecl> {
    let bytes = masked.as_bytes();
    let mut cursor = skip_ws(masked, start + "func".len());
    let mut receiver = None;
    let mut receiver_param = None;
    let mut name = None;
    let mut params = Vec::new();
    let mut generic = false;
    if bytes.get(cursor) == Some(&b'(') {
        let close = matching_delim(masked, cursor, b'(', b')')?;
        let after = skip_ws(masked, close + 1);
        if let Some((ident, ident_end)) = ident_at(masked, after)
            && masked.as_bytes().get(skip_ws(masked, ident_end)) == Some(&b'(')
        {
            receiver_param = parse_params(masked, cursor).into_iter().next();
            generic = masked[cursor + 1..close].contains('[');
            receiver = receiver_type_name(&masked[cursor + 1..close]);
            name = Some(ident.to_owned());
            cursor = ident_end;
        } else {
            params = parse_params(masked, cursor);
            cursor = close + 1;
        }
    } else if let Some((ident, ident_end)) = ident_at(masked, cursor) {
        name = Some(ident.to_owned());
        cursor = ident_end;
    } else {
        return None;
    }
    if name.is_some() {
        cursor = skip_ws(masked, cursor);
        if bytes.get(cursor) == Some(&b'[') {
            generic = true;
            cursor = matching_delim(masked, cursor, b'[', b']')? + 1;
        }
        cursor = skip_ws(masked, cursor);
        if bytes.get(cursor) == Some(&b'(') {
            params = parse_params(masked, cursor);
            let close = matching_delim(masked, cursor, b'(', b')')?;
            cursor = close + 1;
        }
    }
    // Result list, then the body brace. Go inserts a semicolon at a line end,
    // so a `{` on a later line is not this function's body: `Now func()
    // time.Time` inside a struct is a function *type*, and the next `{` may
    // belong to an unrelated declaration far below.
    let signature_end = skip_ws(masked, cursor);
    let body_open = find_func_body(masked, signature_end);
    if body_open.is_none() && name.is_none() {
        return None;
    }
    let body_close = body_open.and_then(|open| matching_delim(masked, open, b'{', b'}'));
    Some(FuncDecl {
        file,
        name,
        receiver,
        receiver_param,
        params,
        start,
        signature_end: body_open.unwrap_or(cursor),
        body_open,
        body_close,
        generic,
    })
}

fn receiver_type_name(text: &str) -> Option<String> {
    let mut last = None;
    for token in text.split(|ch: char| !(ch.is_alphanumeric() || ch == '_')) {
        if !token.is_empty() {
            last = Some(token.to_owned());
        }
    }
    last
}

/// Offset of the `{` opening a function body at or after `start`, or `None`
/// when a newline (or `;`) at delimiter depth zero comes first: `Now func()
/// time.Time` in a struct is a function type, not a literal with a body.
fn find_func_body(masked: &str, start: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'{' if depth == 0 => return Some(i),
            b'\n' | b';' if depth == 0 => return None,
            _ => {}
        }
        i += 1;
    }
    None
}

#[derive(Debug, Clone)]
pub(super) struct FieldSpec {
    /// Declared name, or `None` for an unnamed parameter/result type.
    name: Option<String>,
    offset: usize,
    pub(super) type_text: String,
}

/// Parse a Go parameter or result list (the text between `(` and `)`) into
/// field specs, preserving unnamed types and expanding grouped named fields
/// (`a, b http.Handler` -> two fields sharing `http.Handler`).
pub(super) fn parse_field_specs(masked: &str, start: usize, end: usize) -> Vec<FieldSpec> {
    let bytes = masked.as_bytes();
    let mut specs = Vec::new();
    let mut pending: Vec<(String, usize)> = Vec::new();
    let flush_pending_as_types =
        |specs: &mut Vec<FieldSpec>, pending: &mut Vec<(String, usize)>| {
            for (name, offset) in pending.drain(..) {
                specs.push(FieldSpec {
                    name: None,
                    offset,
                    type_text: name,
                });
            }
        };
    for (seg_start, seg_end) in split_top_level(masked, start, end) {
        let (seg_start, seg_end) = trim_range(masked, seg_start, seg_end);
        if seg_start >= seg_end {
            continue;
        }
        let mut classified = false;
        let first_byte = bytes[seg_start];
        if !matches!(first_byte, b'*' | b'[' | b'(' | b'&' | b'.')
            && let Some((ident, ident_end)) = ident_at(masked, seg_start)
            && ident_end <= seg_end
        {
            let is_type_keyword = matches!(ident, "map" | "chan" | "func" | "struct" | "interface");
            let immediate = bytes.get(ident_end).copied();
            let qualified_or_generic = immediate == Some(b'.') || immediate == Some(b'[');
            if !is_type_keyword && !qualified_or_generic {
                let after = skip_ws(masked, ident_end);
                if after >= seg_end {
                    // A bare identifier is either a pending name (when a
                    // later segment carries the type) or an unnamed type.
                    pending.push((ident.to_owned(), seg_start));
                    classified = true;
                } else {
                    let type_text = masked[after..seg_end].trim().to_owned();
                    if !type_text.is_empty() {
                        for (pname, poffset) in pending.drain(..) {
                            specs.push(FieldSpec {
                                name: Some(pname),
                                offset: poffset,
                                type_text: type_text.clone(),
                            });
                        }
                        specs.push(FieldSpec {
                            name: Some(ident.to_owned()),
                            offset: seg_start,
                            type_text,
                        });
                        classified = true;
                    }
                }
            }
        }
        if !classified {
            flush_pending_as_types(&mut specs, &mut pending);
            specs.push(FieldSpec {
                name: None,
                offset: seg_start,
                type_text: masked[seg_start..seg_end].trim().to_owned(),
            });
        }
    }
    flush_pending_as_types(&mut specs, &mut pending);
    specs
}

pub(super) fn parse_params(masked: &str, open: usize) -> Vec<ParamDecl> {
    let Some(close) = matching_delim(masked, open, b'(', b')') else {
        return Vec::new();
    };
    parse_field_specs(masked, open + 1, close)
        .into_iter()
        .map(|spec| ParamDecl {
            name: spec.name.unwrap_or_default(),
            offset: spec.offset,
            type_text: spec.type_text,
        })
        .collect()
}

/// Package-level `var` or `const` specifications (`keyword` is `"var"` or
/// `"const"`), including parenthesized blocks.
pub(super) fn scan_top_decls(masked: &str, keyword: &str) -> Vec<TopVar> {
    let bytes = masked.as_bytes();
    let keyword_len = keyword.len();
    let mut vars = Vec::new();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0
            && bytes[i..].starts_with(keyword.as_bytes())
            && masked[..i]
                .chars()
                .next_back()
                .is_none_or(|ch| !is_go_ident_char(ch))
            && masked[i + keyword_len..]
                .chars()
                .next()
                .is_some_and(|ch| ch.is_whitespace() || ch == '(')
        {
            let mut cursor = skip_ws(masked, i + keyword_len);
            if bytes.get(cursor) == Some(&b'(') {
                let close = matching_delim(masked, cursor, b'(', b')').unwrap_or(masked.len());
                cursor += 1;
                while cursor < close {
                    let line_end = masked[cursor..close]
                        .find('\n')
                        .map_or(close, |offset| cursor + offset);
                    if let Some(var) = parse_var_spec(masked, cursor, line_end) {
                        vars.push(var);
                    }
                    cursor = line_end + 1;
                }
                i = close + 1;
                continue;
            }
            let end = expression_end(masked, cursor);
            if let Some(var) = parse_var_spec(masked, cursor, end) {
                vars.push(var);
            }
            i = end.saturating_add(1);
            continue;
        }
        i += 1;
    }
    vars
}

fn parse_var_spec(masked: &str, start: usize, end: usize) -> Option<TopVar> {
    let cursor = skip_ws(masked, start);
    let (name, name_end) = ident_at(masked, cursor)?;
    if name_end > end {
        return None;
    }
    let mut i = name_end;
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    while i < end {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'=' if depth == 0 && bytes.get(i + 1) != Some(&b'=') => {
                // Do not skip whitespace here: a string initializer is masked
                // to spaces, so the range must start right after `=` for the
                // source-based constant evaluator to see the literal. Every
                // consumer trims its own view of the range.
                let init_start = i + 1;
                return Some(TopVar {
                    name: name.to_owned(),
                    offset: cursor,
                    init: (init_start < end).then_some((init_start, end)),
                });
            }
            _ => {}
        }
        i += 1;
    }
    Some(TopVar {
        name: name.to_owned(),
        offset: cursor,
        init: None,
    })
}

pub(super) fn scan_bindings(masked: &str) -> Vec<BindingEvent> {
    let bytes = masked.as_bytes();
    let mut events = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_go_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let Some((name, end)) = ident_at(masked, i) else {
            i += 1;
            continue;
        };
        if name == "var" || name == "const" {
            // Declarations without an initializer (`var p string`) still
            // shadow outer names, so every declared name is recorded.
            let mut cursor = skip_ws(masked, end);
            if bytes.get(cursor) == Some(&b'(') {
                let close = matching_delim(masked, cursor, b'(', b')').unwrap_or(masked.len());
                cursor += 1;
                while cursor < close {
                    let line_end = masked[cursor..close]
                        .find('\n')
                        .map_or(close, |offset| cursor + offset);
                    events.extend(decl_spec_bindings(masked, cursor, line_end));
                    cursor = line_end + 1;
                }
                i = close + 1;
            } else {
                let decl_end = expression_end(masked, cursor);
                events.extend(decl_spec_bindings(masked, cursor, decl_end));
                i = decl_end.max(end);
            }
            continue;
        }
        if matches!(
            name,
            "func"
                | "type"
                | "package"
                | "import"
                | "return"
                | "if"
                | "for"
                | "range"
                | "switch"
                | "case"
                | "go"
                | "defer"
                | "struct"
                | "interface"
                | "map"
                | "chan"
                | "select"
        ) {
            i = end;
            continue;
        }
        let after = skip_ws(masked, end);
        if let Some(op_len) = compound_assign_len(masked, after) {
            // `p += "/v1"` is a write: record it with no evaluable
            // initializer so a later use fails closed instead of reusing the
            // value before the write.
            let init_end = expression_end(masked, after + op_len);
            for (offset, lhs_name) in assignment_lhs_names(masked, after) {
                events.push(BindingEvent {
                    offset,
                    name: lhs_name,
                    depth: brace_depth_at(masked, offset),
                    scope_end: binding_scope_end(masked, offset),
                    init: None,
                    is_write: true,
                });
            }
            i = init_end.max(end);
            continue;
        }
        let init_start = if masked[after..].starts_with(":=") {
            Some(after + 2)
        } else if bytes.get(after) == Some(&b'=') && bytes.get(after + 1) != Some(&b'=') {
            Some(after + 1)
        } else {
            None
        };
        if let Some(init_start) = init_start {
            let is_declaration = masked[after..].starts_with(":=");
            // A control header without a `;` separator (`for _, v := range xs
            // {`) would otherwise treat the body `{` as part of the
            // initializer and skip every binding inside the body: stop the
            // initializer at the body and resume scanning inside it.
            let mut init_end = expression_end(masked, init_start);
            let mut resume = None;
            if let Some(body_open) = control_header_body_open(masked, after)
                && init_end > body_open
            {
                init_end = body_open;
                resume = Some(body_open + 1);
            }
            // Keep the raw range: string initializers are masked to spaces and
            // consumers trim against the source.
            let init = (init_start < init_end).then_some((init_start, init_end));
            // `p, err := build()` declares every name before the operator;
            // each shares the same initializer range. Selector/pointer targets
            // on the same LHS (`h, s.handler = ...`) are skipped without
            // dropping the other declared names.
            for (offset, lhs_name) in assignment_lhs_names(masked, after) {
                events.push(BindingEvent {
                    offset,
                    name: lhs_name,
                    depth: brace_depth_at(masked, offset),
                    scope_end: if is_declaration {
                        declaration_scope_end(masked, offset)
                    } else {
                        binding_scope_end(masked, offset)
                    },
                    init,
                    is_write: !is_declaration,
                });
            }
            i = resume.unwrap_or(init_end.max(end));
            continue;
        }
        i = end;
    }
    events
}

/// Length of a Go compound assignment operator at `idx` (`+=`, `<<=`, ...).
fn compound_assign_len(masked: &str, idx: usize) -> Option<usize> {
    [
        "<<=", ">>=", "&^=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    ]
    .iter()
    .find(|op| masked[idx..].starts_with(**op))
    .map(|op| op.len())
}

/// Simple identifier names on the LHS of the assignment operator at
/// `op_offset` (`h, s.handler = ...` -> `h`). Selector, pointer, and index
/// targets are writes to existing values, not bindings.
fn assignment_lhs_names(masked: &str, op_offset: usize) -> Vec<(usize, String)> {
    let bytes = masked.as_bytes();
    let mut end = op_offset.min(bytes.len());
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let mut start = end;
    let mut depth = 0usize;
    while start > 0 {
        let byte = bytes[start - 1];
        match byte {
            b')' | b']' => depth += 1,
            b'(' | b'[' => depth = depth.saturating_sub(1),
            b'\n' if depth == 0 => {
                // A line break directly after a comma continues the LHS list
                // (`h,\n\ts.handler = ...`): keep scanning backwards.
                let mut prev = start - 1;
                while prev > 0 && bytes[prev - 1].is_ascii_whitespace() {
                    prev -= 1;
                }
                if prev == 0 || bytes[prev - 1] != b',' {
                    break;
                }
            }
            b'{' | b'}' | b';' if depth == 0 => break,
            _ => {}
        }
        start -= 1;
    }
    let mut lhs_start = skip_ws(masked, start);
    loop {
        if masked[lhs_start..].starts_with("else") && word_boundary(masked, lhs_start, "else") {
            lhs_start = skip_ws(masked, lhs_start + "else".len());
            continue;
        }
        if let Some((word, word_end)) = ident_at(masked, lhs_start) {
            let after_word = skip_ws(masked, word_end);
            if bytes.get(after_word) == Some(&b':') && bytes.get(after_word + 1) != Some(&b'=') {
                lhs_start = skip_ws(masked, after_word + 1);
                continue;
            }
            if word == "case" && after_word > word_end {
                // A same-line clause declaration (`case 1: h := ...`): skip
                // the clause expression and its terminating colon. A receive
                // clause (`case x := <-ch:`) has no colon before the operator,
                // so `x` stays as the LHS name.
                let mut depth = 0usize;
                let mut cursor = after_word;
                let mut colon = None;
                while cursor < end {
                    match bytes[cursor] {
                        b'(' | b'[' | b'{' => depth += 1,
                        b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                        b':' if depth == 0 && bytes.get(cursor + 1) != Some(&b'=') => {
                            colon = Some(cursor);
                            break;
                        }
                        _ => {}
                    }
                    cursor += 1;
                }
                lhs_start = skip_ws(masked, colon.map_or(after_word, |pos| pos + 1));
                continue;
            }
            if matches!(word, "if" | "for" | "switch" | "select") && after_word > word_end {
                lhs_start = after_word;
                continue;
            }
        }
        break;
    }
    let mut names = Vec::new();
    for (seg_start, seg_end) in split_top_level(masked, lhs_start, end) {
        let (seg_start, seg_end) = trim_range(masked, seg_start, seg_end);
        if seg_start >= seg_end {
            continue;
        }
        if let Some((name, name_end)) = ident_at(masked, seg_start)
            && name_end == seg_end
        {
            names.push((seg_start, name.to_owned()));
        }
    }
    names
}

/// Binding events for one `var`/`const` specification: every declared name
/// shares the spec's initializer range (or none).
fn decl_spec_bindings(masked: &str, start: usize, end: usize) -> Vec<BindingEvent> {
    let mut events = Vec::new();
    let mut cursor = skip_ws(masked, start);
    let mut names: Vec<(usize, String)> = Vec::new();
    while let Some((name, name_end)) = ident_at(masked, cursor) {
        names.push((cursor, name.to_owned()));
        let after = skip_ws(masked, name_end);
        if masked.as_bytes().get(after) == Some(&b',') {
            cursor = skip_ws(masked, after + 1);
            continue;
        }
        cursor = after;
        break;
    }
    if names.is_empty() {
        return events;
    }
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    let mut init = None;
    let mut i = cursor;
    while i < end {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'=' if depth == 0 && bytes.get(i + 1) != Some(&b'=') => {
                init = (i + 1 < end).then_some((i + 1, end));
                break;
            }
            _ => {}
        }
        i += 1;
    }
    for (offset, name) in names {
        events.push(BindingEvent {
            offset,
            name,
            depth: brace_depth_at(masked, offset),
            scope_end: declaration_scope_end(masked, offset),
            init,
            is_write: false,
        });
    }
    events
}

// ---------------------------------------------------------------------------
// Call scanning
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReceiverExpr {
    /// Base identifier of the receiver expression (`s` in `s.mux.Handle`).
    pub(super) base: String,
    /// Selector fields applied to the base, in source order (`s.mux.r` ->
    /// `["mux", "r"]`, each with its own offset).
    pub(super) fields: Vec<(String, usize)>,
}

#[derive(Debug, Clone)]
pub(super) struct GoCall {
    pub(super) callee: String,
    pub(super) receiver: Option<ReceiverExpr>,
    pub(super) dot: usize,
    pub(super) open: usize,
    pub(super) close: usize,
    pub(super) args: Vec<(usize, usize)>,
}

impl GoCall {
    pub(super) fn arg(&self, index: usize) -> Option<(usize, usize)> {
        self.args.get(index).copied()
    }
}

pub(super) fn scan_calls(masked: &str) -> Vec<GoCall> {
    let bytes = masked.as_bytes();
    let mut calls = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'.' {
            i += 1;
            continue;
        }
        let name_start = skip_ws(masked, i + 1);
        let Some((callee, name_end)) = ident_at(masked, name_start) else {
            i += 1;
            continue;
        };
        let open = skip_ws(masked, name_end);
        if bytes.get(open) != Some(&b'(') {
            i = name_end;
            continue;
        }
        let Some(close) = matching_delim(masked, open, b'(', b')') else {
            i = name_end;
            continue;
        };
        calls.push(GoCall {
            callee: callee.to_owned(),
            receiver: receiver_before(masked, i),
            dot: i,
            open,
            close,
            args: split_top_level(masked, open + 1, close),
        });
        i = open + 1;
    }
    calls
}

/// Receiver expression ending before `dot`: `r.Get` -> base `r`,
/// `s.mux.HandleFunc` -> base `s` with field `mux`, `r.With(mw).Get` -> base
/// `r` (the middleware call chain is skipped).
fn receiver_before(masked: &str, dot: usize) -> Option<ReceiverExpr> {
    let bytes = masked.as_bytes();
    let mut i = dot;
    let mut fields: Vec<(String, usize)> = Vec::new();
    loop {
        i = skip_ws_back(masked, i);
        if i == 0 {
            return None;
        }
        if bytes[i - 1] == b')' {
            let open = matching_delim_back(masked, i - 1, b'(', b')')?;
            let callee_end = skip_ws_back(masked, open);
            let callee_start = {
                let mut start = callee_end;
                while start > 0 && is_go_ident_byte(bytes[start - 1]) {
                    start -= 1;
                }
                start
            };
            if callee_start == callee_end {
                return None;
            }
            let before = skip_ws_back(masked, callee_start);
            if before > 0 && bytes[before - 1] == b'.' {
                i = before - 1;
                continue;
            }
            // A plain function call has no receiver binding.
            return None;
        }
        let end = i;
        let mut start = i;
        while start > 0 && is_go_ident_byte(bytes[start - 1]) {
            start -= 1;
        }
        if start == end {
            return None;
        }
        if start > 0 && bytes[start - 1] == b'.' {
            // Selector segment: keep it and keep walking towards the base.
            fields.push((masked[start..end].to_owned(), start));
            i = start - 1;
            continue;
        }
        fields.reverse();
        return Some(ReceiverExpr {
            base: masked[start..end].to_owned(),
            fields,
        });
    }
}

// ---------------------------------------------------------------------------
