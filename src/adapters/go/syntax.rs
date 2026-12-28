//! Go function-literal, control-header, case-clause, and type-expression scanners.

use super::*;

/// A function literal body in masked text. `synchronous` is true only when the
/// literal is immediately invoked (`func() { ... }()`) and is not the operand
/// of `defer`/`go`: only then does its body run before the next statement.
pub(super) struct FuncLiteralRange {
    pub(super) body_open: usize,
    pub(super) body_close: usize,
    pub(super) synchronous: bool,
}

/// Bodies of func literals in masked text, each flagged as running
/// synchronously at its own site or not. Nested literals are included: a write
/// inside one is only synchronous when every enclosing literal is.
pub(super) fn func_literal_ranges(masked: &str) -> Vec<FuncLiteralRange> {
    let bytes = masked.as_bytes();
    let mut ranges = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_go_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let Some((word, end)) = ident_at(masked, i) else {
            i += 1;
            continue;
        };
        if word != "func" {
            i = end;
            continue;
        }
        let func_start = i;
        i = end;
        if !func_in_expression_position(masked, func_start) {
            continue;
        }
        let after = skip_ws(masked, end);
        if ident_at(masked, after).is_some() {
            // `func name(...)`: a declaration, not a literal.
            continue;
        }
        if bytes.get(after) == Some(&b'(')
            && let Some(close) = matching_delim(masked, after, b'(', b')')
        {
            let post = skip_ws(masked, close + 1);
            // `func (r T) name(...)` is a method declaration, not a literal.
            if ident_at(masked, post)
                .is_some_and(|(_, name_end)| bytes.get(skip_ws(masked, name_end)) == Some(&b'('))
            {
                i = close + 1;
                continue;
            }
        }
        let Some(body_open) = func_literal_body_open(masked, after) else {
            continue;
        };
        let Some(body_close) = matching_delim(masked, body_open, b'{', b'}') else {
            continue;
        };
        let deferred_or_go = ident_ending_at(masked, skip_ws_back(masked, func_start))
            .is_some_and(|word| word == "defer" || word == "go");
        let after_close = skip_ws(masked, body_close + 1);
        // Go's semicolon insertion ends the statement after a `}` at end of
        // line, so a `(` on the next line cannot invoke this literal.
        let invoked = bytes.get(after_close) == Some(&b'(')
            && !masked[body_close..after_close].contains('\n');
        ranges.push(FuncLiteralRange {
            body_open,
            body_close,
            synchronous: invoked && !deferred_or_go,
        });
    }
    ranges
}

/// Whether the `func` keyword at `offset` starts an expression (a func
/// literal) rather than a declaration or a function type: the preceding token
/// must be able to precede an expression.
fn func_in_expression_position(masked: &str, offset: usize) -> bool {
    let bytes = masked.as_bytes();
    let before = skip_ws_back(masked, offset);
    if before == 0 {
        return true;
    }
    let byte = bytes[before - 1];
    if is_go_ident_byte(byte) {
        return ident_ending_at(masked, before)
            .is_some_and(|word| matches!(word, "return" | "go" | "defer" | "case" | "else"));
    }
    !matches!(byte, b')' | b']' | b'}')
}

/// The identifier ending at `end` in `text`, if one does.
fn ident_ending_at(text: &str, end: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut start = end;
    while start > 0 && is_go_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    (start < end).then(|| &text[start..end])
}

/// Offset of the `{` opening a func literal's body after its signature at
/// `start`, or None when `start` begins a function type (no body). Stops at the
/// end of the expression so a bare `func()` type cannot claim a later block.
fn func_literal_body_open(masked: &str, start: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' if depth > 0 => depth -= 1,
            b')' | b']' | b',' | b';' | b':' | b'=' | b'\n' | b'}' if depth == 0 => return None,
            b'{' if depth == 0 => {
                // `struct{...}`/`interface{...}` in the return type opens a
                // brace that is not the body.
                if let Some(word) = ident_ending_at(masked, skip_ws_back(masked, i))
                    && matches!(word, "struct" | "interface")
                {
                    i = matching_delim(masked, i, b'{', b'}')? + 1;
                    continue;
                }
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Offset where a declaration binding at `offset` (`:=`, `var`, `const`) goes
/// out of scope. A `:=` in an `if`/`for`/`switch` header (`if h := ...; cond
/// {`) is scoped to that statement's block; a declaration in a `switch`/
/// `select` case-clause body is scoped to its clause; all other declarations
/// end at the close of their enclosing brace block.
pub(super) fn declaration_scope_end(masked: &str, offset: usize) -> usize {
    control_header_scope_end(masked, offset)
        .or_else(|| case_clause_body_scope_end(masked, offset))
        .unwrap_or_else(|| enclosing_block_end(masked, offset))
}

/// The control keyword starting the statement whose header contains `offset`,
/// skipping `else` prefixes and same-line statement labels (`Loop: for ...`).
fn control_header_keyword(masked: &str, offset: usize) -> Option<(&'static str, usize)> {
    let bytes = masked.as_bytes();
    let offset = offset.min(bytes.len());
    let mut depth = 0usize;
    let mut start = offset;
    while start > 0 {
        let byte = bytes[start - 1];
        match byte {
            b')' | b']' => depth += 1,
            b'(' | b'[' => depth = depth.saturating_sub(1),
            b'\n' if depth == 0 => {
                // A line break directly after a comma continues a multiline
                // LHS list (`if x,\n\th := ...`): keep scanning backwards for
                // the control keyword.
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
    let mut pos = skip_ws(masked, start);
    loop {
        if masked[pos..].starts_with("else") && word_boundary(masked, pos, "else") {
            pos = skip_ws(masked, pos + "else".len());
            continue;
        }
        // Skip same-line statement labels (`Loop: for ...`).
        if let Some((word, end)) = ident_at(masked, pos)
            && !matches!(
                word,
                "if" | "for" | "switch" | "case" | "default" | "select"
            )
        {
            let colon = skip_ws(masked, end);
            if bytes.get(colon) == Some(&b':') && bytes.get(colon + 1) != Some(&b'=') {
                pos = skip_ws(masked, colon + 1);
                continue;
            }
        }
        break;
    }
    let keyword = if masked[pos..].starts_with("if") && word_boundary(masked, pos, "if") {
        "if"
    } else if masked[pos..].starts_with("for") && word_boundary(masked, pos, "for") {
        "for"
    } else if masked[pos..].starts_with("switch") && word_boundary(masked, pos, "switch") {
        "switch"
    } else if masked[pos..].starts_with("case") && word_boundary(masked, pos, "case") {
        "case"
    } else if masked[pos..].starts_with("default") && word_boundary(masked, pos, "default") {
        "default"
    } else {
        return None;
    };
    Some((keyword, pos))
}

fn control_header_scope_end(masked: &str, offset: usize) -> Option<usize> {
    let (keyword, pos) = control_header_keyword(masked, offset)?;
    if matches!(keyword, "case" | "default") {
        // `select`/`switch` case-clause bindings are scoped to their clause.
        return Some(case_clause_scope_end(masked, offset));
    }
    let header_start = skip_ws(masked, pos + keyword.len());
    let body_open = find_header_body_open(masked, header_start)?;
    let body_close = matching_delim(masked, body_open, b'{', b'}')?;
    if keyword == "if" {
        Some(else_chain_end(masked, body_close))
    } else {
        Some(body_close)
    }
}

/// The `{` opening the body of the `if`/`for`/`switch` statement whose header
/// contains `offset` (`None` outside a control header or for `case`/`default`).
pub(super) fn control_header_body_open(masked: &str, offset: usize) -> Option<usize> {
    let (keyword, pos) = control_header_keyword(masked, offset)?;
    if matches!(keyword, "case" | "default") {
        return None;
    }
    let header_start = skip_ws(masked, pos + keyword.len());
    find_header_body_open(masked, header_start)
}

/// Scope end for a declaration directly inside a `switch`/`select` case-clause
/// body: the next `case`/`default` at the clause's brace level or the closing
/// `}` of the enclosing statement. Returns `None` when `offset` is not directly
/// in a case clause (nested blocks scope on their own).
fn case_clause_body_scope_end(masked: &str, offset: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let offset = offset.min(bytes.len());
    let mut depth = 0usize;
    let mut i = offset;
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b'}' => depth += 1,
            b'{' if depth == 0 => {
                let block_open = i;
                let mut clause_seen = false;
                let mut inner = block_open + 1;
                let mut inner_depth = 0usize;
                while inner < offset {
                    match bytes[inner] {
                        b'{' => inner_depth += 1,
                        b'}' => inner_depth = inner_depth.saturating_sub(1),
                        _ => {}
                    }
                    if inner_depth == 0
                        && ((bytes[inner..].starts_with(b"case")
                            && word_boundary(masked, inner, "case"))
                            || (bytes[inner..].starts_with(b"default")
                                && word_boundary(masked, inner, "default")))
                    {
                        clause_seen = true;
                    }
                    inner += 1;
                }
                return clause_seen.then(|| case_clause_scope_end(masked, offset));
            }
            b'{' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// End of a `case`/`default` clause starting at `offset`: the next `case` or
/// `default` at the same brace level, or the closing `}` of the enclosing
/// `select`/`switch`.
fn case_clause_scope_end(masked: &str, offset: usize) -> usize {
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    let mut i = offset.min(bytes.len());
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            _ if depth == 0 => {
                if bytes[i..].starts_with(b"case") && word_boundary(masked, i, "case") {
                    return i;
                }
                if bytes[i..].starts_with(b"default") && word_boundary(masked, i, "default") {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// First `{` at paren/bracket depth zero at or after `start` (the body of a
/// control statement header), skipping brace groups that belong to function
/// literals, composite literals, or inline `struct`/`interface` types.
pub(super) fn find_header_body_open(masked: &str, start: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    let mut i = start.min(bytes.len());
    while i < bytes.len() {
        let byte = bytes[i];
        if depth == 0 {
            match byte {
                b'{' => return Some(i),
                b'}' => return None,
                _ => {}
            }
            if is_go_ident_start(byte) {
                let Some((word, word_end)) = ident_at(masked, i) else {
                    i += 1;
                    continue;
                };
                match word {
                    "func" if word_boundary(masked, i, "func") => {
                        let sig_end = skip_func_signature(masked, i)?;
                        let after = skip_ws(masked, sig_end);
                        if bytes.get(after) == Some(&b'{') {
                            let close = matching_delim(masked, after, b'{', b'}')?;
                            i = close + 1;
                        } else {
                            i = sig_end.max(word_end);
                        }
                        continue;
                    }
                    "struct" | "interface" if word_boundary(masked, i, word) => {
                        let after = skip_ws(masked, word_end);
                        if bytes.get(after) == Some(&b'{') {
                            let close = matching_delim(masked, after, b'{', b'}')?;
                            let after_type = skip_ws(masked, close + 1);
                            if bytes.get(after_type) == Some(&b'{') {
                                let literal_close = matching_delim(masked, after_type, b'{', b'}')?;
                                i = literal_close + 1;
                            } else {
                                i = close + 1;
                            }
                        } else {
                            i = word_end;
                        }
                        continue;
                    }
                    "map" if word_boundary(masked, i, "map") => {
                        if let Some(next) = skip_composite_literal(masked, i) {
                            i = next;
                        } else {
                            i = word_end;
                        }
                        continue;
                    }
                    _ => {
                        i = word_end;
                        continue;
                    }
                }
            }
            if byte == b'['
                && is_type_prefix_position(masked, i)
                && let Some(next) = skip_composite_literal(masked, i)
            {
                i = next;
                continue;
            }
        }
        match byte {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Whether a `[` at `idx` starts a slice/array type rather than indexing.
fn is_type_prefix_position(masked: &str, idx: usize) -> bool {
    let bytes = masked.as_bytes();
    let mut i = idx.min(bytes.len());
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    if i == 0 {
        return true;
    }
    let prev = bytes[i - 1];
    if is_go_ident_byte(prev) {
        let mut start = i - 1;
        while start > 0 && is_go_ident_byte(bytes[start - 1]) {
            start -= 1;
        }
        let word = &masked[start..i];
        return matches!(
            word,
            "if" | "for"
                | "switch"
                | "range"
                | "else"
                | "case"
                | "return"
                | "go"
                | "defer"
                | "select"
        );
    }
    matches!(
        prev,
        b'(' | b'['
            | b'{'
            | b','
            | b';'
            | b'='
            | b':'
            | b'!'
            | b'&'
            | b'|'
            | b'+'
            | b'-'
            | b'*'
            | b'/'
            | b'%'
            | b'^'
            | b'<'
            | b'>'
            | b'~'
    )
}

/// Skip a Go type expression starting at `start`, returning the offset just
/// past it.
fn skip_type_expr(masked: &str, start: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut i = skip_ws(masked, start);
    loop {
        match bytes.get(i).copied()? {
            b'*' => {
                i = skip_ws(masked, i + 1);
            }
            b'(' => {
                let close = matching_delim(masked, i, b'(', b')')?;
                return Some(close + 1);
            }
            b'[' => {
                let close = matching_delim(masked, i, b'[', b']')?;
                i = skip_ws(masked, close + 1);
            }
            b'<' if bytes.get(i + 1) == Some(&b'-') => {
                i = skip_ws(masked, i + 2);
            }
            _ if masked[i..].starts_with("map") && word_boundary(masked, i, "map") => {
                i = skip_ws(masked, i + 3);
                if bytes.get(i) != Some(&b'[') {
                    return None;
                }
                let close = matching_delim(masked, i, b'[', b']')?;
                i = skip_ws(masked, close + 1);
            }
            _ if masked[i..].starts_with("chan") && word_boundary(masked, i, "chan") => {
                i = skip_ws(masked, i + 4);
                if bytes.get(i) == Some(&b'<') && bytes.get(i + 1) == Some(&b'-') {
                    i = skip_ws(masked, i + 2);
                }
            }
            _ if masked[i..].starts_with("func") && word_boundary(masked, i, "func") => {
                return skip_func_signature(masked, i);
            }
            _ if masked[i..].starts_with("struct") && word_boundary(masked, i, "struct") => {
                let after = skip_ws(masked, i + 6);
                if bytes.get(after) != Some(&b'{') {
                    return None;
                }
                let close = matching_delim(masked, after, b'{', b'}')?;
                return Some(close + 1);
            }
            _ if masked[i..].starts_with("interface") && word_boundary(masked, i, "interface") => {
                let after = skip_ws(masked, i + 9);
                if bytes.get(after) != Some(&b'{') {
                    return None;
                }
                let close = matching_delim(masked, after, b'{', b'}')?;
                return Some(close + 1);
            }
            _ if is_go_ident_start(bytes[i]) => {
                let (_, mut end) = ident_at(masked, i)?;
                loop {
                    let after = skip_ws(masked, end);
                    if bytes.get(after) == Some(&b'.') {
                        let seg = skip_ws(masked, after + 1);
                        let (_, seg_end) = ident_at(masked, seg)?;
                        end = seg_end;
                    } else {
                        break;
                    }
                }
                let after = skip_ws(masked, end);
                if bytes.get(after) == Some(&b'[')
                    && let Some(close) = matching_delim(masked, after, b'[', b']')
                {
                    end = close + 1;
                }
                return Some(end);
            }
            _ => return None,
        }
    }
}

/// End of a Go function type or literal signature (parameters and optional
/// result), not including a following body or composite-literal brace.
fn skip_func_signature(masked: &str, start: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let after = skip_ws(masked, start + "func".len());
    if bytes.get(after) != Some(&b'(') {
        return None;
    }
    let close = matching_delim(masked, after, b'(', b')')?;
    let end = close + 1;
    let next = skip_ws(masked, end);
    let Some(next_byte) = bytes.get(next).copied() else {
        return Some(end);
    };
    match next_byte {
        b'(' => {
            let result_close = matching_delim(masked, next, b'(', b')')?;
            Some(result_close + 1)
        }
        b'{' | b';' | b',' | b')' | b']' | b'}' => Some(end),
        _ => skip_type_expr(masked, next).map_or(Some(end), Some),
    }
}

/// If a composite literal begins at `start` (an array/slice/map/struct/
/// function type prefix followed by `{...}`), return the offset after its
/// closing brace.
fn skip_composite_literal(masked: &str, start: usize) -> Option<usize> {
    let end = skip_type_expr(masked, start)?;
    let bytes = masked.as_bytes();
    let after = skip_ws(masked, end);
    if bytes.get(after) != Some(&b'{') {
        return None;
    }
    let close = matching_delim(masked, after, b'{', b'}')?;
    Some(close + 1)
}

fn else_chain_end(masked: &str, mut close: usize) -> usize {
    loop {
        let after = skip_ws(masked, close + 1);
        if !(masked[after..].starts_with("else") && word_boundary(masked, after, "else")) {
            return close;
        }
        let mut cursor = skip_ws(masked, after + "else".len());
        if masked[cursor..].starts_with("if") && word_boundary(masked, cursor, "if") {
            cursor = skip_ws(masked, cursor + "if".len());
        }
        let Some(open) = find_header_body_open(masked, cursor) else {
            return close;
        };
        let Some(next_close) = matching_delim(masked, open, b'{', b'}') else {
            return close;
        };
        close = next_close;
    }
}
