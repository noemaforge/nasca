//! File-level function, class, and parameter type scanning.

use super::*;

/// Leading parameter list of a handler expression (`(req, res) => ...`,
/// `async (req: Request) => ...`, `function h(req, res)`); `Some` (possibly
/// with zero parameters) means the text really was a function or arrow header.
pub(super) fn parse_leading_params(handler: &str) -> Option<Vec<(String, String)>> {
    let bytes = handler.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            let close = find_matching_masked(handler, i, b'(', b')')?;
            let after = skip_ws(handler, close + 1);
            if bytes.get(after) == Some(&b':')
                || bytes.get(after) == Some(&b'=')
                || bytes.get(after) == Some(&b'{')
                || handler[after..].starts_with("=>")
            {
                return Some(parse_type_params(handler, i, close));
            }
            return None;
        }
        if !is_js_ident_byte(bytes[i]) && !bytes[i].is_ascii_whitespace() {
            return None;
        }
        i += 1;
    }
    None
}

/// Parse `(name: Type, ...)` into typed parameter pairs. Parameters without an
/// annotation keep an empty type string.
pub(super) fn parse_type_params(text: &str, open: usize, close: usize) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in split_top_level_ts(&text[open + 1..close], b',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some(colon) = top_level_colon(part) else {
            let name = part.trim_start_matches("...").trim();
            if is_simple_js_ident(name.trim_end_matches('?')) {
                out.push((name.trim_end_matches('?').to_owned(), String::new()));
            }
            continue;
        };
        let mut name = part[..colon].trim();
        for modifier in [
            "public",
            "private",
            "protected",
            "readonly",
            "override",
            "static",
        ] {
            if let Some(rest) = name.strip_prefix(modifier)
                && rest.starts_with(char::is_whitespace)
            {
                name = rest.trim();
            }
        }
        let name = name.trim_start_matches("...").trim().trim_end_matches('?');
        let ty = part[colon + 1..].trim();
        if is_simple_js_ident(name) {
            out.push((name.to_owned(), ty.to_owned()));
        }
    }
    out
}

/// End of a type expression starting at `start`: stops at a top-level body
/// brace, arrow, semicolon, comma, initializer `=`, or non-continued newline.
pub(super) fn scan_type_text_end(masked: &str, text: &str, start: usize) -> usize {
    scan_type_text_end_in(masked, text, start, true)
}

/// [`scan_type_text_end`] with control over a top-level `=>`: a return
/// annotation ends there (an expression body follows), while a declaration
/// annotation keeps it (a function type) and ends at the initializer `=`.
pub(super) fn scan_type_text_end_in(
    masked: &str,
    text: &str,
    start: usize,
    stop_at_arrow: bool,
) -> usize {
    let bytes = masked.as_bytes();
    let mut depth = 0i32;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b'{' if depth == 0 => {
                // A type may itself start with an object literal
                // (`): { items: Product[] } {`): only the leading balanced
                // group is part of the type, a later brace starts the body.
                if i == start
                    && let Some(close) = find_matching_masked(masked, i, b'{', b'}')
                {
                    i = close + 1;
                    continue;
                }
                break;
            }
            b'}' if depth == 0 => break,
            b'<' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'=' => {}
            b'>' if depth > 0 => depth -= 1,
            b'=' if depth == 0 => {
                let next = bytes.get(i + 1);
                if next == Some(&b'>') {
                    if stop_at_arrow {
                        break;
                    }
                } else if next != Some(&b'=') {
                    // A plain `=` starts an initializer, not a type.
                    break;
                }
            }
            b';' | b',' if depth == 0 => break,
            b'\n' | b'\r' if depth == 0 => {
                let before = trim_whitespace_slice(text, start, i);
                let mut next = i;
                while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                    next += 1;
                }
                let continues = before.ends_with('|')
                    || before.ends_with('&')
                    || before.ends_with(',')
                    || before.ends_with('<')
                    || before.ends_with('(')
                    || before.ends_with('[')
                    || matches!(bytes.get(next), Some(b'|' | b'&'));
                if !continues {
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    trim_range(text, start, i).1
}

/// Return annotation after a parameter list: `: Type`, or nothing.
pub(super) fn parse_return_annotation(
    text: &str,
    masked: &str,
    from: usize,
) -> (Option<String>, usize) {
    let p = skip_ws(masked, from);
    if masked.as_bytes().get(p) != Some(&b':') {
        return (None, from);
    }
    let start = skip_ws(masked, p + 1);
    let end = scan_type_text_end(masked, text, start);
    (Some(text[start..end].trim().to_owned()), end)
}

/// Parse a `class Name ... { ... }` declaration starting after the `class`
/// keyword; fills `types` and returns the body brace range.
pub(super) fn scan_class_decl(
    lex: &Lexed,
    types: &mut FileTypes,
    from: usize,
) -> Option<(usize, usize)> {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut p = skip_ws(masked, from);
    let (name, name_end) = parse_ident_at(masked, p)?;
    p = skip_ws(masked, name_end);
    let mut type_params = Vec::new();
    if bytes.get(p) == Some(&b'<')
        && let Some(close) = find_matching_ts_angle_masked(masked, p)
    {
        for part in split_top_level_ts(&masked[p + 1..close], b',') {
            let part = part.trim();
            let param_end = part
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
                .unwrap_or(part.len());
            let param = part[..param_end].trim();
            if is_simple_js_ident(param) {
                type_params.push(param.to_owned());
            }
        }
        p = skip_ws(masked, close + 1);
    }
    let mut bases = Vec::new();
    let heritage_len = if starts_with_keyword(masked, p, "extends") {
        Some("extends".len())
    } else if starts_with_keyword(masked, p, "implements") {
        Some("implements".len())
    } else {
        None
    };
    if let Some(kw_len) = heritage_len {
        let ext_start = skip_ws(masked, p + kw_len);
        let mut depth = 0i32;
        let mut i = ext_start;
        while i < bytes.len() {
            match bytes[i] {
                b'<' | b'(' | b'[' => depth += 1,
                b'>' | b')' | b']' => depth -= 1,
                b'{' if depth == 0 => break,
                _ => {}
            }
            i += 1;
        }
        for part in split_top_level_ts(&masked[ext_start..i], b',') {
            let part = part.trim();
            if !part.is_empty() {
                // Keep the full base application (`Base<Store>`) so class
                // reference following can see its type arguments; consumers
                // that need a bare class name apply `base_type_name`.
                bases.push(part.to_owned());
            }
        }
        p = i;
    }
    if bytes.get(p) != Some(&b'{') {
        return None;
    }
    let close = find_matching_masked(masked, p, b'{', b'}')?;
    let class = types.classes.entry(name).or_default();
    class.bases = bases;
    class.type_params = type_params;
    scan_class_body(lex, class, p + 1, close);
    Some((p, close))
}

pub(super) fn scan_class_body(lex: &Lexed, class: &mut ClassTypes, start: usize, end: usize) {
    let text = &lex.no_comments;
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut i = start;
    while i < end {
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let word_start = i;
        i += 1;
        while i < end && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        let word = &masked[word_start..i];
        if matches!(
            word,
            "public"
                | "private"
                | "protected"
                | "readonly"
                | "static"
                | "async"
                | "abstract"
                | "override"
                | "declare"
                | "accessor"
        ) {
            continue;
        }
        let mut after = skip_ws(masked, i);
        if bytes.get(after) == Some(&b'<')
            && let Some(close) = find_matching_ts_angle_masked(masked, after)
        {
            after = skip_ws(masked, close + 1);
        }
        if bytes.get(after) == Some(&b'(') {
            let Some(close) = find_matching_masked(masked, after, b'(', b')') else {
                i = after + 1;
                continue;
            };
            let params = parse_type_params(text, after, close);
            let (ret, next) = parse_return_annotation(text, masked, close + 1);
            if word == "constructor" {
                for (name, ty) in params {
                    if !ty.is_empty() {
                        class.fields.entry(name).or_default().push(ty);
                    }
                }
            } else {
                class
                    .methods
                    .entry(word.to_owned())
                    .or_default()
                    .push(TypeSig { params, ret });
            }
            i = next;
            if let Some(body_open) = find_body_open(masked, next)
                && let Some(body_close) = find_matching_masked(masked, body_open, b'{', b'}')
            {
                i = body_close + 1;
            }
            continue;
        }
        if bytes.get(after) == Some(&b':') {
            let type_start = skip_ws(masked, after + 1);
            // A field annotation may be a function type (`(x: A) => B`), so
            // only the initializer `=` ends it.
            let type_end = scan_type_text_end_in(masked, text, type_start, false);
            if type_end > type_start {
                class
                    .fields
                    .entry(word.to_owned())
                    .or_default()
                    .push(text[type_start..type_end].trim().to_owned());
            }
            i = type_end;
            continue;
        }
        if bytes.get(after) == Some(&b'=') {
            // Field initializer: skip to the statement end at depth zero.
            i = return_expr_range(masked, after + 1, end).2;
            continue;
        }
        i = after;
    }
}

/// Index type declarations of one file: functions, classes, and block scopes.
pub(super) fn scan_file_types(lex: &Lexed) -> FileTypes {
    let mut types = FileTypes::default();
    let text = &lex.no_comments;
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        let word = &masked[start..i];
        if start > 0 && bytes[start - 1] == b'.' {
            continue;
        }
        match word {
            "class" => {
                if let Some((_, close)) = scan_class_decl(lex, &mut types, i) {
                    i = close + 1;
                }
            }
            "function" => {
                let mut p = skip_ws(masked, i);
                if bytes.get(p) == Some(&b'*') {
                    p = skip_ws(masked, p + 1);
                }
                let Some((name, name_end)) = parse_ident_at(masked, p) else {
                    continue;
                };
                p = skip_ws(masked, name_end);
                if bytes.get(p) == Some(&b'<')
                    && let Some(close) = find_matching_ts_angle_masked(masked, p)
                {
                    p = skip_ws(masked, close + 1);
                }
                if bytes.get(p) != Some(&b'(') {
                    continue;
                }
                let Some(close) = find_matching_masked(masked, p, b'(', b')') else {
                    continue;
                };
                let params = parse_type_params(text, p, close);
                let (ret, next) = parse_return_annotation(text, masked, close + 1);
                types.functions.entry(name).or_default().push(TypeSig {
                    params: params.clone(),
                    ret,
                });
                if let Some(body_open) = find_body_open(masked, next)
                    && let Some(body_close) = find_matching_masked(masked, body_open, b'{', b'}')
                {
                    types.scopes.push((body_open, body_close + 1, params));
                    i = body_close + 1;
                    continue;
                }
                i = next;
            }
            "const" | "let" | "var" => {
                let Some((name, name_end)) = parse_ident_at(masked, skip_ws(masked, i)) else {
                    continue;
                };
                let mut p = skip_ws(masked, name_end);
                if bytes.get(p) == Some(&b':') {
                    let type_start = skip_ws(masked, p + 1);
                    let type_end = scan_type_text_end_in(masked, text, type_start, false);
                    p = skip_ws(masked, type_end);
                }
                if bytes.get(p) != Some(&b'=') {
                    i = p;
                    continue;
                }
                let init = skip_ws(masked, p + 1);
                let mut is_function = false;
                let mut params = Vec::new();
                let mut ret = None;
                let mut body = None;
                let mut q = init;
                if starts_with_keyword(masked, q, "async") {
                    q = skip_ws(masked, q + "async".len());
                }
                if bytes.get(q) == Some(&b'(')
                    && let Some(close) = find_matching_masked(masked, q, b'(', b')')
                {
                    let after = skip_ws(masked, close + 1);
                    let (parsed_ret, next) = parse_return_annotation(text, masked, after);
                    let arrow_pos = skip_ws(masked, next);
                    if masked[arrow_pos..].starts_with("=>") || bytes.get(arrow_pos) == Some(&b'{')
                    {
                        is_function = true;
                        params = parse_type_params(text, q, close);
                        ret = parsed_ret;
                        let arrow = skip_ws(masked, next).max(next);
                        let body_start = if masked[arrow..].starts_with("=>") {
                            skip_ws(masked, arrow + 2)
                        } else {
                            arrow
                        };
                        if bytes.get(body_start) == Some(&b'{')
                            && let Some(body_close) =
                                find_matching_masked(masked, body_start, b'{', b'}')
                        {
                            body = Some((body_start, body_close + 1));
                        }
                    }
                } else if starts_with_keyword(masked, q, "function") {
                    let mut r = skip_ws(masked, q + "function".len());
                    if let Some((_, end)) = parse_ident_at(masked, r) {
                        r = skip_ws(masked, end);
                    }
                    if bytes.get(r) == Some(&b'(')
                        && let Some(close) = find_matching_masked(masked, r, b'(', b')')
                    {
                        let (parsed_ret, _) = parse_return_annotation(text, masked, close + 1);
                        is_function = true;
                        params = parse_type_params(text, r, close);
                        ret = parsed_ret;
                        if let Some(body_open) = find_body_open(masked, close + 1)
                            && let Some(body_close) =
                                find_matching_masked(masked, body_open, b'{', b'}')
                        {
                            body = Some((body_open, body_close + 1));
                        }
                    }
                }
                if is_function {
                    types.functions.entry(name).or_default().push(TypeSig {
                        params: params.clone(),
                        ret,
                    });
                    if let Some((body_start, body_end)) = body {
                        types.scopes.push((body_start, body_end, params));
                        i = body_end;
                    }
                }
            }
            _ => {}
        }
    }
    types
}
