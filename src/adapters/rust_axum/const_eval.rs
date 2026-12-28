//! Collection and evaluation of `const`/`static` bindings and `use` imports.

use super::*;

/// One open brace while collecting constants: a real block (bindings are
/// lexically scoped to it) or a transparent item-macro body (never a scope).
enum ConstBlock {
    Scope { open: usize, members: Vec<usize> },
    Transparent,
}

/// Collect `const`/`static` initializers from one source file.
///
/// Macro invocation token trees (including `macro_rules! name { ... }`
/// templates) are skipped like the schema scanner does (item-defining macros
/// stay transparent), and `const` generic parameters (`impl<const N: usize>`)
/// are rejected by their preceding `<`/`,` token. Each binding records the
/// byte range of the block it lives in so resolution can respect lexical
/// scope.
///
/// Limitation: a brace block inside a transparent item macro is still modeled
/// as a scope, so a constant declared in a `cfg_if!` branch body is not
/// visible at module scope; the route then fails closed to an exclusion
/// instead of resolving.
pub(super) fn collect_const_bindings(
    source: &str,
    file_idx: usize,
    by_name: &mut HashMap<String, Vec<ConstBinding>>,
) {
    let bytes = source.as_bytes();
    let mut prev: Option<u8> = None;
    let mut i = 0usize;
    let mut pending: Vec<(String, ConstBinding)> = Vec::new();
    let mut blocks: Vec<ConstBlock> = Vec::new();
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'{' => {
                blocks.push(ConstBlock::Scope {
                    open: i,
                    members: Vec::new(),
                });
                prev = Some(b'{');
                i += 1;
                continue;
            }
            b'}' => {
                if let Some(ConstBlock::Scope { open, members }) = blocks.pop() {
                    for member in members {
                        pending[member].1.scope_start = open;
                        pending[member].1.scope_end = i;
                    }
                }
                prev = Some(b'}');
                i += 1;
                continue;
            }
            _ => {}
        }
        if !is_ident_start(bytes[i]) {
            prev = Some(bytes[i]);
            i = advance_char(source, i);
            continue;
        }
        let end = scan_ident_end(source, i);
        let word = &source[i..end];
        let bang = skip_trivia_until(source, end, bytes.len());
        if bytes.get(bang) == Some(&b'!') {
            let mut open = skip_trivia_until(source, bang + 1, bytes.len());
            // `macro_rules! name { ... }` (and any `name! ident ...` spelling)
            // puts the macro name between `!` and the token tree. The tree is
            // a template, never live code, so skip it like `scan_route_calls`.
            if open < bytes.len() && is_ident_start(bytes[open]) {
                let name_end = scan_ident_end(source, open);
                open = skip_trivia_until(source, name_end, bytes.len());
            }
            if let Some(&delimiter) = bytes.get(open) {
                if delimiter == b'{' && TRANSPARENT_ITEM_MACROS.contains(&word) {
                    blocks.push(ConstBlock::Transparent);
                    prev = Some(b'{');
                    i = open + 1;
                    continue;
                }
                let close_byte = match delimiter {
                    b'{' => Some(b'}'),
                    b'(' => Some(b')'),
                    b'[' => Some(b']'),
                    _ => None,
                };
                if let Some(close_byte) = close_byte
                    && let Some(close) = find_matching_delim(source, open, delimiter, close_byte)
                {
                    prev = Some(close_byte);
                    i = close + 1;
                    continue;
                }
            }
        }
        if (word == "const" || word == "static")
            // `&'static str` is a lifetime, not a `static` declaration.
            && !(word == "static" && prev == Some(b'\''))
            && !matches!(prev, Some(b'<' | b','))
            && let Some((name, expr_start, expr_end)) = parse_const_binding(source, end)
        {
            let member = pending.len();
            pending.push((
                name,
                ConstBinding {
                    file_idx,
                    expr_start,
                    expr_end,
                    scope_start: 0,
                    scope_end: source.len(),
                },
            ));
            if let Some(ConstBlock::Scope { members, .. }) = blocks
                .iter_mut()
                .rev()
                .find(|block| matches!(block, ConstBlock::Scope { .. }))
            {
                members.push(member);
            }
        }
        prev = Some(bytes[end - 1]);
        i = end;
    }
    // Unbalanced source: keep the bindings inside the unclosed block scoped.
    for block in blocks {
        if let ConstBlock::Scope { open, members } = block {
            for member in members {
                pending[member].1.scope_start = open;
                pending[member].1.scope_end = source.len();
            }
        }
    }
    for (name, binding) in pending {
        by_name.entry(name).or_default().push(binding);
    }
}

/// Parse `NAME: Type = <expr>;` after a `const`/`static` keyword, returning the
/// name and the initializer range.
fn parse_const_binding(source: &str, keyword_end: usize) -> Option<(String, usize, usize)> {
    let bytes = source.as_bytes();
    let pos = skip_trivia_until(source, keyword_end, bytes.len());
    if bytes.get(pos) == Some(&b'{') {
        // Inline `const { ... }` block, not an item.
        return None;
    }
    let (name_end, name) = scan_logical_ident(source, pos);
    if name == "mut" {
        // `static mut` can be reassigned: its initializer is not the value.
        return None;
    }
    if name == "_"
        || matches!(
            name.as_str(),
            "fn" | "unsafe" | "extern" | "impl" | "trait" | "async" | "move" | "where"
        )
    {
        return None;
    }

    // Type annotation up to the initializer `=`; an item without one ends at
    // `;`/`}` (trait associated const) and is not a binding.
    let mut i = name_end;
    let mut depth = 0usize;
    let mut eq = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'{' | b'}' | b';' if depth == 0 => return None,
            b'=' if depth == 0 => {
                let prev = if i > 0 { bytes[i - 1] } else { 0 };
                let next = bytes.get(i + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>') && next != b'=' && next != b'>' {
                    eq = Some(i);
                    break;
                }
            }
            _ => {}
        }
        i = advance_char(source, i);
    }
    let eq = eq?;

    // Initializer ends at the top-level `;` of the item.
    let expr_start = eq + 1;
    let mut j = expr_start;
    let mut depth = 0usize;
    while j < bytes.len() {
        if let Some(next) = skip_noncode_at(source, j) {
            j = next;
            continue;
        }
        match bytes[j] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'}' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            b';' if depth == 0 => {
                let start = skip_trivia_until(source, expr_start, j);
                return (start < j).then_some((name, expr_start, j));
            }
            _ => {}
        }
        j = advance_char(source, j);
    }
    None
}

/// Collect `use` imports from one source file, with their block scope.
///
/// Named imports (`use a::b::NAME;`, `use a::b::{NAME, OTHER as X};`) are
/// recorded; glob imports are not modeled. Macro token trees are skipped like
/// [`collect_const_bindings`] does, so a template's `use` is never live code.
pub(super) fn collect_use_bindings(
    source: &str,
    file_idx: usize,
    by_name: &mut HashMap<String, Vec<UseBinding>>,
) {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut pending: Vec<(String, UseBinding)> = Vec::new();
    let mut blocks: Vec<ConstBlock> = Vec::new();
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'{' => {
                blocks.push(ConstBlock::Scope {
                    open: i,
                    members: Vec::new(),
                });
                i += 1;
                continue;
            }
            b'}' => {
                if let Some(ConstBlock::Scope { open, members }) = blocks.pop() {
                    for member in members {
                        pending[member].1.scope_start = open;
                        pending[member].1.scope_end = i;
                    }
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        if !is_ident_start(bytes[i]) {
            i = advance_char(source, i);
            continue;
        }
        let end = scan_ident_end(source, i);
        let word = &source[i..end];
        let bang = skip_trivia_until(source, end, bytes.len());
        if bytes.get(bang) == Some(&b'!') {
            let mut open = skip_trivia_until(source, bang + 1, bytes.len());
            if open < bytes.len() && is_ident_start(bytes[open]) {
                let name_end = scan_ident_end(source, open);
                open = skip_trivia_until(source, name_end, bytes.len());
            }
            if let Some(&delimiter) = bytes.get(open) {
                if delimiter == b'{' && TRANSPARENT_ITEM_MACROS.contains(&word) {
                    blocks.push(ConstBlock::Transparent);
                    i = open + 1;
                    continue;
                }
                let close_byte = match delimiter {
                    b'{' => Some(b'}'),
                    b'(' => Some(b')'),
                    b'[' => Some(b']'),
                    _ => None,
                };
                if let Some(close_byte) = close_byte
                    && let Some(close) = find_matching_delim(source, open, delimiter, close_byte)
                {
                    i = close + 1;
                    continue;
                }
            }
        }
        if word == "use"
            && let Some((bindings, after)) = parse_use_item(source, end)
        {
            for (name, segments) in bindings {
                let member = pending.len();
                pending.push((
                    name,
                    UseBinding {
                        file_idx,
                        use_offset: i,
                        scope_start: 0,
                        scope_end: source.len(),
                        segments,
                    },
                ));
                if let Some(ConstBlock::Scope { members, .. }) = blocks
                    .iter_mut()
                    .rev()
                    .find(|block| matches!(block, ConstBlock::Scope { .. }))
                {
                    members.push(member);
                }
            }
            i = after;
            continue;
        }
        i = end;
    }
    // Unbalanced source: keep the bindings inside the unclosed block scoped.
    for block in blocks {
        if let ConstBlock::Scope { open, members } = block {
            for member in members {
                pending[member].1.scope_start = open;
                pending[member].1.scope_end = source.len();
            }
        }
    }
    for (name, binding) in pending {
        by_name.entry(name).or_default().push(binding);
    }
}

/// Collect inline `mod NAME { ... }` bodies from one source file.
///
/// Out-of-line `mod NAME;` declarations are not recorded (their modules are
/// other files). Each module records the block it is declared in, because an
/// item is in scope for its whole block (so a fn-local `mod a` shadows a
/// file `mod a;` at every offset of the fn, including before the `mod`).
/// Macro token trees are skipped like [`collect_const_bindings`] does, except
/// transparent item macros (`cfg_if!`), whose bodies are live code.
pub(super) fn collect_inline_mods(source: &str) -> Vec<InlineMod> {
    let bytes = source.as_bytes();
    let mut mods = Vec::new();
    // Open braces of the enclosing blocks; `None` is a transparent item-macro
    // body, which is not a scope.
    let mut blocks: Vec<Option<usize>> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'{' => {
                blocks.push(Some(i));
                i += 1;
                continue;
            }
            b'}' => {
                blocks.pop();
                i += 1;
                continue;
            }
            _ => {}
        }
        if !is_ident_start(bytes[i]) {
            i = advance_char(source, i);
            continue;
        }
        let end = scan_ident_end(source, i);
        let word = &source[i..end];
        let bang = skip_trivia_until(source, end, bytes.len());
        if bytes.get(bang) == Some(&b'!') {
            let mut open = skip_trivia_until(source, bang + 1, bytes.len());
            if open < bytes.len() && is_ident_start(bytes[open]) {
                let name_end = scan_ident_end(source, open);
                open = skip_trivia_until(source, name_end, bytes.len());
            }
            if let Some(&delimiter) = bytes.get(open) {
                if delimiter == b'{' && TRANSPARENT_ITEM_MACROS.contains(&word) {
                    blocks.push(None);
                    i = open + 1;
                    continue;
                }
                let close_byte = match delimiter {
                    b'{' => Some(b'}'),
                    b'(' => Some(b')'),
                    b'[' => Some(b']'),
                    _ => None,
                };
                if let Some(close_byte) = close_byte
                    && let Some(close) = find_matching_delim(source, open, delimiter, close_byte)
                {
                    i = close + 1;
                    continue;
                }
            }
        }
        if word == "mod" {
            let name_start = skip_trivia_until(source, end, bytes.len());
            if name_start < bytes.len() && is_ident_start(bytes[name_start]) {
                let (name_end, name) = scan_logical_ident(source, name_start);
                let open = skip_trivia_until(source, name_end, bytes.len());
                if bytes.get(open) == Some(&b'{')
                    && let Some(close) = find_matching_delim(source, open, b'{', b'}')
                {
                    let scope_start = blocks.iter().rev().flatten().next().copied().unwrap_or(0);
                    let scope_end = if scope_start == 0 {
                        source.len()
                    } else {
                        find_matching_delim(source, scope_start, b'{', b'}').unwrap_or(source.len())
                    };
                    mods.push(InlineMod {
                        name,
                        open,
                        close,
                        scope_start,
                        scope_end,
                    });
                    // Keep scanning inside for nested inline modules; the body
                    // is a block of its own.
                    blocks.push(Some(open));
                    i = open + 1;
                    continue;
                }
                i = name_end;
                continue;
            }
        }
        i = end;
    }
    mods
}

/// One name imported by a `use` tree: the local name and the imported path.
type UseImport = (String, Vec<String>);

/// Parse a `use` item after its keyword: the names it binds and the offset
/// after the terminating `;`.
fn parse_use_item(source: &str, keyword_end: usize) -> Option<(Vec<UseImport>, usize)> {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut i = keyword_end;
    let mut end = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b';' if depth == 0 => {
                end = Some(i);
                break;
            }
            _ => {}
        }
        i = advance_char(source, i);
    }
    let end = end?;
    let mut bindings = Vec::new();
    parse_use_tree(source, keyword_end, end, &mut Vec::new(), &mut bindings);
    Some((bindings, end + 1))
}

/// Flatten one `use` tree in `[start, end)` into `(local name, segments)`.
///
/// Handles nested groups (`a::{b, c::{d, e as f}}`), aliases, `self` inside a
/// group and leading `::`. Glob imports are dropped (not modeled).
fn parse_use_tree(
    source: &str,
    start: usize,
    end: usize,
    prefix: &mut Vec<String>,
    out: &mut Vec<UseImport>,
) {
    let bytes = source.as_bytes();
    let mut pos = skip_trivia_until(source, start, end);
    if pos + 1 < end && bytes[pos] == b':' && bytes[pos + 1] == b':' {
        pos = skip_trivia_until(source, pos + 2, end);
    }
    loop {
        if pos >= end {
            return;
        }
        if bytes[pos] == b'{' {
            let Some(close) = find_matching_delim(source, pos, b'{', b'}') else {
                return;
            };
            // Each item of a group resolves from the prefix that led to the
            // group: a sibling's own path segments must not leak into it.
            let group_len = prefix.len();
            for (item_start, item_end) in split_top_level_ranges(source, pos + 1, close, b',') {
                let item_start = skip_trivia_until(source, item_start, item_end);
                let item_end = trim_trivia_end(source, item_start, item_end);
                if item_start < item_end {
                    prefix.truncate(group_len);
                    parse_use_tree(source, item_start, item_end, prefix, out);
                }
            }
            prefix.truncate(group_len);
            return;
        }
        if bytes[pos] == b'*' {
            // Glob import: not modeled.
            return;
        }
        let (segment_end, raw_segment) = scan_logical_ident(source, pos);
        if raw_segment.is_empty() {
            return;
        }
        // `use a::{self, ...}` imports `a` itself.
        let self_in_group = raw_segment == "self" && !prefix.is_empty();
        let segment = if self_in_group {
            prefix.last().cloned().unwrap_or_default()
        } else {
            raw_segment
        };
        pos = skip_trivia_until(source, segment_end, end);
        if pos + 1 < end && bytes[pos] == b':' && bytes[pos + 1] == b':' {
            prefix.push(segment);
            pos = skip_trivia_until(source, pos + 2, end);
            continue;
        }
        // Optional `as alias`.
        let mut local = segment.clone();
        if pos < end && is_ident_start(bytes[pos]) {
            let (as_end, word) = scan_logical_ident(source, pos);
            if word == "as" {
                let alias_pos = skip_trivia_until(source, as_end, end);
                let (_, alias) = scan_logical_ident(source, alias_pos);
                if alias.is_empty() {
                    return;
                }
                local = alias;
            }
        }
        let mut segments = prefix.clone();
        if !self_in_group {
            segments.push(segment);
        }
        out.push((local, segments));
        return;
    }
}

/// Fold one Rust string expression: literals, constant identifiers, enclosing
/// parentheses, and `concat!(...)`.
///
/// `allow_consts` is false inside `concat!(...)`: Rust's `concat!` only
/// accepts literals, so a constant operand there is not folded.
#[allow(clippy::too_many_arguments)] // source span plus folding context and cycle guard
pub(super) fn eval_const_expr(
    files: &[FileData],
    consts: &ConstIndex,
    file_idx: usize,
    start: usize,
    end: usize,
    depth: usize,
    allow_consts: bool,
    visiting: &mut HashSet<(usize, usize)>,
) -> Option<String> {
    if depth > MAX_CONST_DEPTH {
        return None;
    }
    let source = &files[file_idx].source;
    let mut start = skip_trivia_until(source, start, end);
    let mut end = trim_trivia_end(source, start, end);
    if start >= end {
        return None;
    }
    // Strip balanced enclosing parentheses.
    while source.as_bytes()[start] == b'(' {
        let close = find_matching_delim(source, start, b'(', b')')?;
        if skip_trivia_until(source, close + 1, end) != end {
            break;
        }
        start = skip_trivia_until(source, start + 1, close);
        end = trim_trivia_end(source, start, close);
        if start >= end {
            return None;
        }
    }
    if let Some((value, after)) = parse_string_literal_at(source, start, end)
        && skip_trivia_until(source, after, end) == end
    {
        return Some(value);
    }
    let (segments, after) = parse_const_path(source, start, end)?;
    let after = skip_trivia_until(source, after, end);
    if after == end {
        if !allow_consts {
            return None;
        }
        return consts.resolve_path(files, file_idx, start, &segments, depth, visiting);
    }
    // `concat!(...)` of foldable arguments.
    if segments.len() == 1 && segments[0] == "concat" && source.as_bytes().get(after) == Some(&b'!')
    {
        let open = skip_trivia_until(source, after + 1, end);
        if source.as_bytes().get(open) == Some(&b'(') {
            let close = find_matching_delim(source, open, b'(', b')')?;
            if skip_trivia_until(source, close + 1, end) != end {
                return None;
            }
            let mut value = String::new();
            for (part_start, part_end) in split_top_level_ranges(source, open + 1, close, b',') {
                if skip_trivia_until(source, part_start, part_end) >= part_end {
                    continue;
                }
                value.push_str(&eval_const_expr(
                    files,
                    consts,
                    file_idx,
                    part_start,
                    part_end,
                    depth + 1,
                    false,
                    visiting,
                )?);
            }
            return Some(value);
        }
    }
    None
}

/// Parse a Rust path (`MCP_PATH`, `super::auth::MCP_PATH`, `crate::x::Y`)
/// and return its segments plus the offset after the path.
fn parse_const_path(source: &str, start: usize, end: usize) -> Option<(Vec<String>, usize)> {
    let bytes = source.as_bytes();
    let mut pos = skip_trivia_until(source, start, end);
    if bytes.get(pos) == Some(&b':') && bytes.get(pos + 1) == Some(&b':') {
        pos += 2;
    }
    let mut segments = Vec::new();
    loop {
        pos = skip_trivia_until(source, pos, end);
        if pos >= end || !is_ident_start(bytes[pos]) {
            return None;
        }
        let (ident_end, ident) = scan_logical_ident(source, pos);
        segments.push(ident);
        pos = skip_trivia_until(source, ident_end.min(end), end);
        if pos + 1 < end && bytes[pos] == b':' && bytes[pos + 1] == b':' {
            pos += 2;
            continue;
        }
        return Some((segments, pos));
    }
}

fn trim_trivia_end(source: &str, start: usize, end: usize) -> usize {
    let bytes = source.as_bytes();
    let mut end = end;
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    end
}

/// Split `[start, end)` on a top-level separator byte, skipping strings and
/// comments.
fn split_top_level_ranges(
    source: &str,
    start: usize,
    end: usize,
    separator: u8,
) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut item = start;
    let mut i = start;
    while i < end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            byte if byte == separator && depth == 0 => {
                ranges.push((item, i));
                item = i + 1;
            }
            _ => {}
        }
        i = advance_char(source, i);
    }
    ranges.push((item, end));
    ranges
}

/// First comma at top level in `[start, end)`, delimiting the path argument of
/// `.route(path, method_router)` / `.route_service(path, service)`.
pub(super) fn find_top_level_comma(source: &str, start: usize, end: usize) -> Option<usize> {
    split_top_level_ranges(source, start, end, b',')
        .first()
        .and_then(|&(_, item_end)| (item_end < end).then_some(item_end))
}

/// Resolve a path expression to a static string (literal or folded constant).
pub(super) fn resolve_path_expr(
    files: &[FileData],
    consts: &ConstIndex,
    file_idx: usize,
    start: usize,
    end: usize,
) -> Option<String> {
    let mut visiting = HashSet::new();
    eval_const_expr(files, consts, file_idx, start, end, 0, true, &mut visiting)
}
