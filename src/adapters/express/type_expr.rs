//! Type expression helpers, local declarations, and response call scanning.

use super::*;

/// Top-level `callee(args)` at the end of an expression.
pub(super) fn top_level_call(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut candidate: Option<usize> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' => {
                if depth == 0 {
                    candidate = Some(i);
                }
                depth += 1;
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    if i == bytes.len() - 1 {
                        let open = candidate?;
                        return Some((text[..open].trim(), &text[open + 1..i]));
                    }
                    candidate = None;
                }
            }
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Dot of the last top-level member access (`a.b.c` -> dot before `c`).
pub(super) fn top_level_member_dot(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut last = None;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'.' if depth == 0 => last = Some(i),
            _ => {}
        }
        i += 1;
    }
    last
}

/// Byte index of the `as` keyword of a top-level `expr as Type`.
pub(super) fn top_level_as_index(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        if depth == 0
            && i > 0
            && (bytes[i - 1].is_ascii_whitespace() || matches!(bytes[i - 1], b')' | b']' | b'}'))
            && starts_with_keyword(text, i, "as")
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Split `expr as Type` at the top level into `(expr, Type)`. Chained
/// assertions (`x as unknown as Order`) split at the last `as`, so the final
/// asserted type is the one that names the value.
pub(super) fn split_top_level_as(text: &str) -> Option<(&str, &str)> {
    let mut last = None;
    let mut offset = 0usize;
    let mut rest = text;
    while let Some(i) = top_level_as_index(rest) {
        last = Some(offset + i);
        offset += i + 2;
        rest = &text[offset..];
    }
    let i = last?;
    let asserted = text[i + 2..].trim();
    if asserted.is_empty() {
        return None;
    }
    Some((text[..i].trim(), asserted))
}

/// Whether the handler expression itself is a function or arrow (possibly
/// wrapped in balanced parentheses or a trailing `as` assertion). Returns the
/// unwrapped handler and masked handler slices. Tokens inside call arguments
/// do not count: `decorate(controller, () => 1)` is not function-shaped.
pub(super) fn handler_function_view<'a, 'b>(
    handler: &'a str,
    masked: &'b str,
) -> Option<(&'a str, &'b str)> {
    let mut handler = strip_outer_parens_ts(handler);
    let mut masked = strip_outer_parens_ts(masked);
    loop {
        if parse_leading_params(handler).is_some()
            || starts_with_keyword(masked, 0, "function")
            || is_async_function_prefix(masked)
            || has_top_level_arrow(masked)
        {
            return Some((handler, masked));
        }
        let as_idx = top_level_as_index(masked)?;
        handler = strip_outer_parens_ts(&handler[..as_idx]);
        masked = strip_outer_parens_ts(&masked[..as_idx]);
    }
}

pub(super) fn is_async_function_prefix(masked: &str) -> bool {
    if !starts_with_keyword(masked, 0, "async") {
        return false;
    }
    let after = skip_ws(masked, "async".len());
    starts_with_keyword(masked, after, "function")
}

/// Whether a `=>` appears at top level (not inside call arguments, blocks, or
/// parentheses).
pub(super) fn has_top_level_arrow(masked: &str) -> bool {
    let bytes = masked.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 && bytes.get(i + 1) == Some(&b'>') => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// Range of one local declarator initializer starting at `from`: stops at a
/// top-level comma, semicolon, or non-continued newline. Returns
/// `(start, end, next, comma_terminated)`.
pub(super) fn local_init_range(
    masked: &str,
    from: usize,
    end: usize,
) -> (usize, usize, usize, bool) {
    let bytes = masked.as_bytes();
    let mut i = skip_ws(masked, from);
    let start = i;
    let mut depth = 0i32;
    while i < end {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b',' if depth == 0 => {
                return (start, i, skip_ws(masked, i + 1), true);
            }
            b';' if depth == 0 => {
                return (start, i, skip_ws(masked, i + 1), false);
            }
            b'\n' | b'\r' if depth == 0 => {
                let next = skip_ws(masked, i + 1);
                let continues = bytes.get(next).is_some_and(|byte| {
                    matches!(
                        *byte,
                        b'.' | b'?'
                            | b'+'
                            | b'-'
                            | b'*'
                            | b'/'
                            | b'|'
                            | b'&'
                            | b','
                            | b')'
                            | b']'
                            | b'}'
                    )
                });
                if !continues {
                    return (start, i, i, false);
                }
            }
            _ => {}
        }
        i += 1;
    }
    (start, i, i, false)
}

/// Type of property `key` in an object-literal type annotation
/// (`{ cache: Order }` -> `Order`).
pub(super) fn extract_object_type_property(ty: &str, key: &str) -> Option<String> {
    let trimmed = ty.trim();
    let bytes = trimmed.as_bytes();
    if bytes.first() != Some(&b'{') {
        return None;
    }
    let close = find_matching_masked(trimmed, 0, b'{', b'}')?;
    if close != trimmed.len() - 1 {
        return None;
    }
    let inner = &trimmed[1..close];
    let ib = inner.as_bytes();
    let mut members = Vec::new();
    let mut depth = 0i32;
    let mut angle = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < ib.len() {
        if let Some(after) = skip_local_quoted(inner, i) {
            i = after;
            continue;
        }
        match ib[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'<' => angle += 1,
            b'>' if i > 0 && ib[i - 1] == b'=' => {}
            b'>' if angle > 0 => angle -= 1,
            b';' | b',' if depth == 0 && angle == 0 => {
                members.push(&inner[start..i]);
                start = i + 1;
            }
            b'\n' | b'\r' if depth == 0 && angle == 0 => {
                members.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    members.push(&inner[start..]);
    for member in members {
        let mut member = member.trim();
        if member.is_empty() {
            continue;
        }
        if starts_with_keyword(member, 0, "readonly") {
            member = member["readonly".len()..].trim_start();
        }
        let member_bytes = member.as_bytes();
        let (member_key, rest) = match member_bytes.first().copied() {
            Some(quote @ (b'\'' | b'"')) => {
                let close = closing_local_quote(member, 1, quote)?;
                (member[1..close].to_owned(), &member[close + 1..])
            }
            Some(byte) if is_js_ident_start(byte) => {
                let (name, end) = parse_ident_at(member, 0)?;
                (name, &member[end..])
            }
            _ => continue,
        };
        let mut rest = rest.trim_start();
        if let Some(after_optional) = rest.strip_prefix('?') {
            rest = after_optional.trim_start();
        }
        if let Some(type_text) = rest.strip_prefix(':')
            && member_key.as_str() == key
        {
            return Some(type_text.trim().to_owned());
        }
    }
    None
}

/// Parse one `const`/`let`/`var` declarator (possibly a destructuring pattern)
/// and its initializer; returns the declarations, next position, and whether
/// a top-level comma continues the declaration list.
pub(super) fn parse_local_declarator(
    text: &str,
    masked: &str,
    start: usize,
    pos: usize,
    scope: (usize, usize),
) -> Option<(Vec<LocalDecl>, usize, bool)> {
    let bytes = text.as_bytes();
    let pattern_start = skip_ws(text, start);
    if pattern_start >= bytes.len() {
        return None;
    }
    if matches!(bytes.get(pattern_start), Some(b'{' | b'[')) {
        let open = bytes[pattern_start];
        let close_byte = if open == b'{' { b'}' } else { b']' };
        let close = find_matching_masked(text, pattern_start, open, close_byte)?;
        let mut q = skip_ws(text, close + 1);
        let mut annotation = None;
        if bytes.get(q) == Some(&b':') {
            let type_start = skip_ws(text, q + 1);
            let type_end = scan_type_text_end_in(masked, text, type_start, false);
            annotation = Some(text[type_start..type_end].trim().to_owned());
            q = skip_ws(text, type_end);
        }
        if bytes.get(q) != Some(&b'=') {
            return Some((Vec::new(), q, false));
        }
        let (init_start, init_end, next, comma) = local_init_range(masked, q + 1, text.len());
        let init = text[init_start..init_end].trim().to_owned();
        let mut decls = Vec::new();
        for raw_entry in split_top_level_ts(&text[pattern_start + 1..close], b',') {
            let raw = raw_entry.trim();
            if raw.is_empty() {
                continue;
            }
            let rest = raw.starts_with("...");
            let entry = raw.trim_start_matches("...").trim();
            if entry.is_empty() {
                continue;
            }
            let (key, bound_part) = match top_level_colon(entry) {
                Some(colon) => (entry[..colon].trim(), entry[colon + 1..].trim()),
                None => (entry, entry),
            };
            let bound = bound_part
                .split_once('=')
                .map_or(bound_part, |(name, _)| name)
                .trim();
            if !is_simple_js_ident(bound) {
                continue;
            }
            let property = if annotation.is_none() && open == b'{' && !rest {
                Some(key.to_owned())
            } else {
                None
            };
            let decl_annotation = annotation.as_ref().map(|annotation| {
                if open == b'{' && !rest {
                    extract_object_type_property(annotation, key)
                        .unwrap_or_else(|| annotation.clone())
                } else {
                    annotation.clone()
                }
            });
            decls.push(LocalDecl {
                name: bound.to_owned(),
                annotation: decl_annotation,
                init: init.clone(),
                pos,
                scope,
                property,
            });
        }
        return Some((decls, next, comma));
    }
    let (name, name_end) = parse_ident_at(text, pattern_start)?;
    let mut p = skip_ws(text, name_end);
    let mut annotation = None;
    if bytes.get(p) == Some(&b':') {
        let type_start = skip_ws(text, p + 1);
        let type_end = scan_type_text_end_in(masked, text, type_start, false);
        annotation = Some(text[type_start..type_end].trim().to_owned());
        p = skip_ws(text, type_end);
    }
    if bytes.get(p) != Some(&b'=') {
        return Some((Vec::new(), p, false));
    }
    let (init_start, init_end, next, comma) = local_init_range(masked, p + 1, text.len());
    let decl = LocalDecl {
        name,
        annotation,
        init: text[init_start..init_end].trim().to_owned(),
        pos,
        scope,
        property: None,
    };
    Some((vec![decl], next, comma))
}

/// Local `const`/`let`/`var` declarations with an optional annotation.
/// `masked` is the same slice with strings/templates/regexes blanked, used to
/// find annotation ends without stopping at a `=` inside a literal.
pub(super) fn local_decls(text: &str, masked: &str) -> Vec<LocalDecl> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut block_stack: Vec<usize> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'{' => {
                block_stack.push(i);
                i += 1;
                continue;
            }
            b'}' => {
                block_stack.pop();
                i += 1;
                continue;
            }
            _ => {}
        }
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        if !matches!(&text[start..i], "const" | "let" | "var") {
            continue;
        }
        let scope = if let Some(&open) = block_stack.last() {
            let end = find_matching_masked(masked, open, b'{', b'}')
                .map(|close| close + 1)
                .unwrap_or(text.len());
            (open, end)
        } else {
            (0, text.len())
        };
        let mut p = skip_ws(text, i);
        loop {
            let Some((decls, next, comma)) = parse_local_declarator(text, masked, p, start, scope)
            else {
                i = p.max(start + 1);
                break;
            };
            out.extend(decls);
            if comma {
                p = next;
                continue;
            }
            i = next;
            break;
        }
    }
    out
}

/// `(receiver, argument, explicit type arguments, call position, method)` of
/// response-write calls anywhere in a handler.
pub(super) type ResponseCall<'a> = (&'a str, &'a str, Option<&'a str>, usize, &'a str);

/// Member access at `i`: `.json` or `['json']`, returning
/// `(method, end of access, start of access)`.
pub(super) fn response_member_at(text: &str, i: usize) -> Option<(&str, usize, usize)> {
    let bytes = text.as_bytes();
    match bytes.get(i)? {
        b'.' => {
            let mut p = i + 1;
            while p < bytes.len() && is_js_ident_byte(bytes[p]) {
                p += 1;
            }
            (p > i + 1).then(|| (&text[i + 1..p], p, i))
        }
        b'[' => {
            let q = skip_ws(text, i + 1);
            let quote = *bytes.get(q)?;
            if quote != b'\'' && quote != b'"' {
                return None;
            }
            let close_quote = closing_local_quote(text, q + 1, quote)?;
            let after = skip_ws(text, close_quote + 1);
            if bytes.get(after) != Some(&b']') {
                return None;
            }
            Some((&text[q + 1..close_quote], after + 1, i))
        }
        _ => None,
    }
}

pub(super) fn response_calls(text: &str) -> Vec<ResponseCall<'_>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        if let Some((method, method_end, access_pos)) = response_member_at(text, i) {
            if matches!(
                method,
                "json" | "send" | "end" | "sendStatus" | "redirect" | "sendFile" | "write"
            ) {
                let mut open = skip_ws(text, method_end);
                // Optional call: `res.json?.(value)` / `res.json?.<T>(value)`.
                if text[open..].starts_with("?.") {
                    open = skip_ws(text, open + 2);
                }
                let mut type_args = None;
                // `res.json<T>(value)` / `res.json <T>(value)`: record and
                // skip an explicit type argument list.
                if bytes.get(open) == Some(&b'<')
                    && let Some(close) = find_matching_angle_ts(text, open)
                {
                    type_args = Some(&text[open + 1..close]);
                    open = skip_ws(text, close + 1);
                }
                if bytes.get(open) == Some(&b'(')
                    && let Some(close) = find_matching_masked(text, open, b'(', b')')
                {
                    let arg = text[open + 1..close].trim();
                    // `res!.json` / `res?.json`: the chain operator is not
                    // part of the receiver.
                    let dot = if access_pos > 0 && matches!(bytes[access_pos - 1], b'?' | b'!') {
                        access_pos - 1
                    } else {
                        access_pos
                    };
                    let start = call_receiver_start(text, dot);
                    out.push((text[start..dot].trim(), arg, type_args, dot, method));
                    i = close + 1;
                    continue;
                }
            }
            i = method_end.max(i + 1);
            continue;
        }
        i += 1;
    }
    out
}

/// Start of the receiver expression that ends at the member dot `dot`.
pub(super) fn call_receiver_start(text: &str, dot: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut i = dot;
    while i > 0 {
        match bytes[i - 1] {
            b')' | b']' | b'}' => depth += 1,
            b'(' | b'[' | b'{' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b';' | b',' | b'=' | b'!' | b'?' | b':' | b'&' | b'|' | b'+' | b'-' | b'*' | b'/'
            | b'%' | b'<' | b'>'
                if depth == 0 =>
            {
                // A chain operator next to the dot (`res?.json`,
                // `res!.json`) is part of the receiver expression.
                if !(matches!(bytes[i - 1], b'?' | b'!') && bytes.get(i) == Some(&b'.')) {
                    break;
                }
            }
            b'\n' | b'\r' if depth == 0 => break,
            b' ' | b'\t' if depth == 0 => {
                // Whitespace only continues a member chain next to a dot
                // (`res . json`); otherwise it ends the receiver.
                let left_is_dot = bytes[..i]
                    .iter()
                    .rposition(|b| !b.is_ascii_whitespace())
                    .is_some_and(|pos| bytes[pos] == b'.');
                let right_is_dot = bytes.get(i) == Some(&b'.');
                if !left_is_dot && !right_is_dot {
                    break;
                }
            }
            _ => {}
        }
        i -= 1;
    }
    while i < dot && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Whether a call receiver is the Express response: either its inferred type
/// is the `Response` nominal, or it is a bare conventional response name.
/// Compound receivers (`client.res`, `response.body`) are not the response.
pub(super) fn is_response_receiver(binding: &TypeBinding, receiver: &str) -> bool {
    if binding.nominal.as_deref() == Some("Response") {
        return true;
    }
    // A known non-response type wins over the conventional name: a
    // block-shadowed `const res = new Mailer()` is not the Express response.
    if binding.nominal.is_some() {
        return false;
    }
    let receiver = receiver.trim();
    is_simple_js_ident(receiver) && matches!(receiver, "res" | "reply" | "response")
}

/// Whether `ty` mentions one of `names` as a whole identifier.
pub(super) fn mentions_ident(ty: &str, names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    let bytes = ty.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(ty, i) {
            i = after;
            continue;
        }
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        if names.iter().any(|name| name == &ty[start..i]) {
            return true;
        }
    }
    false
}

/// Generic arguments of a nominal annotation (`Request<A, B, C, D>` ->
/// `["A", "B", "C", "D"]`); empty when the annotation is not generic.
pub(super) fn nominal_type_args(ty: &str) -> Vec<String> {
    let trimmed = ty.trim();
    for part in split_top_level_ts(trimmed, b'|') {
        let part = part.trim();
        if matches!(part, "null" | "undefined" | "void") {
            continue;
        }
        if let Some((base, args)) = find_ts_generic(part)
            && is_simple_js_ident(base)
            && !is_non_nominal_builtin(base)
        {
            return split_top_level_ts(args, b',')
                .into_iter()
                .map(|arg| arg.trim().to_owned())
                .collect();
        }
    }
    Vec::new()
}

/// The generic argument type of a `Request<Params, ResBody, ReqBody, Query>`
/// member (`params`, `body`, `query`).
pub(super) fn request_member_type<'a>(base: &'a TypeBinding, field: &str) -> Option<&'a str> {
    if base.nominal.as_deref() != Some("Request") {
        return None;
    }
    let index = match field {
        "params" => 0,
        "body" => 2,
        "query" => 3,
        _ => return None,
    };
    base.type_args
        .get(index)
        .map(String::as_str)
        .filter(|ty| !ty.trim().is_empty())
}

/// Identifiers appearing in a type annotation (used to follow class fields
/// that name another user class, including through arrays/unions).
pub(super) fn type_identifier_names(ty: &str) -> Vec<String> {
    let bytes = ty.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(ty, i) {
            i = after;
            continue;
        }
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        out.push(ty[start..i].to_owned());
    }
    out
}

/// First simple type name of an annotation (`Order | undefined` -> `Order`,
/// `Repository<Order>` -> `Repository`).
pub(super) fn nominal_type_name(ty: &str) -> Option<String> {
    let trimmed = ty.trim();
    for part in split_top_level_ts(trimmed, b'|') {
        let part = part.trim();
        if matches!(part, "null" | "undefined" | "void") {
            continue;
        }
        if is_simple_js_ident(part) {
            if is_non_nominal_builtin(part) {
                continue;
            }
            return Some(part.to_owned());
        }
        // A generic application names its base type; the arguments are
        // resolved separately as schema references.
        if let Some(open) = part.find('<') {
            let base = part[..open].trim();
            if is_simple_js_ident(base)
                && find_matching_ts_angle_masked(part, open) == Some(part.len() - 1)
            {
                if is_non_nominal_builtin(base) {
                    continue;
                }
                return Some(base.to_owned());
            }
        }
    }
    None
}

/// TypeScript builtin names that are not nominal types (`any`, `unknown`,
/// primitives, utility types, ...). `Request`/`Response` stay nominal because
/// the handler pass recognizes them as the Express response receiver.
pub(super) fn is_non_nominal_builtin(name: &str) -> bool {
    is_ts_builtin_type(name) && !matches!(name, "Request" | "Response")
}
