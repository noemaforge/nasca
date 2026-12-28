//! Line mapping, token helpers, parsed file representation, and block scope tracking.

use super::*;

// ---------------------------------------------------------------------------
// Line map and citation helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct LineMap {
    line_starts: Vec<usize>,
    pub(super) lines: Vec<String>,
}

impl LineMap {
    pub(super) fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut line_starts = Vec::new();
        let mut lines = Vec::new();
        let mut start = 0usize;
        for (idx, byte) in bytes.iter().enumerate() {
            if *byte == b'\n' {
                line_starts.push(start);
                let mut end = idx;
                if end > start && bytes[end - 1] == b'\r' {
                    end -= 1;
                }
                lines.push(source[start..end].to_owned());
                start = idx + 1;
            }
        }
        if start < source.len() {
            line_starts.push(start);
            let mut end = source.len();
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            lines.push(source[start..end].to_owned());
        }
        Self { line_starts, lines }
    }

    pub(super) fn line_index(&self, offset: usize) -> usize {
        if self.line_starts.is_empty() {
            return 0;
        }
        let index = self.line_starts.partition_point(|start| *start <= offset);
        index
            .saturating_sub(1)
            .min(self.lines.len().saturating_sub(1))
    }

    pub(super) fn citation(&self, file: &str, start_line: usize, end_line: usize) -> Citation {
        if self.lines.is_empty() {
            return Citation {
                file: file.to_owned(),
                start_line: 1,
                end_line: 1,
                snippet: String::new(),
            };
        }
        let last = self.lines.len() - 1;
        let start = start_line.min(last);
        let max_end = start + MAX_SPAN_LINE_DIFF as usize;
        let end = end_line.min(max_end).min(last).max(start);
        Citation {
            file: file.to_owned(),
            start_line: (start + 1) as u32,
            end_line: (end + 1) as u32,
            snippet: self.lines[start..=end].join("\n"),
        }
    }
}

pub(super) fn trim_range(text: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let mut s = start.min(bytes.len());
    let mut e = end.min(bytes.len());
    while s < e && bytes[s].is_ascii_whitespace() {
        s += 1;
    }
    while e > s && bytes[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    (s, e)
}

pub(super) fn skip_ws(text: &str, mut idx: usize) -> usize {
    let bytes = text.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

pub(super) fn skip_ws_back(text: &str, mut idx: usize) -> usize {
    let bytes = text.as_bytes();
    while idx > 0 && bytes[idx - 1].is_ascii_whitespace() {
        idx -= 1;
    }
    idx
}

pub(super) fn is_go_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

pub(super) fn is_go_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Read a Go identifier starting at `idx`, returning `(ident, end)`.
pub(super) fn ident_at(text: &str, idx: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if !bytes.get(idx).is_some_and(|byte| is_go_ident_start(*byte)) {
        return None;
    }
    let mut end = idx + 1;
    while end < bytes.len() && is_go_ident_byte(bytes[end]) {
        end += 1;
    }
    Some((&text[idx..end], end))
}

/// Index of the delimiter closing `open` (`(`/`[`/`{`) in masked text.
pub(super) fn matching_delim(
    text: &str,
    open: usize,
    open_byte: u8,
    close_byte: u8,
) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open) != Some(&open_byte) {
        return None;
    }
    let mut depth = 0usize;
    for (idx, byte) in bytes.iter().enumerate().skip(open) {
        if *byte == open_byte {
            depth += 1;
        } else if *byte == close_byte {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

/// Index of the opening delimiter matching `close` (`)`/`]`/`}`), scanning
/// backwards in masked text.
pub(super) fn matching_delim_back(
    text: &str,
    close: usize,
    open_byte: u8,
    close_byte: u8,
) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(close) != Some(&close_byte) {
        return None;
    }
    let mut depth = 0usize;
    for idx in (0..=close).rev() {
        if bytes[idx] == close_byte {
            depth += 1;
        } else if bytes[idx] == open_byte {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

/// Split `[start, end)` on top-level commas (masked text: no strings or
/// comments to worry about).
pub(super) fn split_top_level(text: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut item = start;
    let mut i = start;
    while i < end.min(bytes.len()) {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                ranges.push((item, i));
                item = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((item, end));
    ranges
}

/// End of the expression starting at `start`: the next newline or `;` at
/// delimiter depth zero (Go's automatic semicolon insertion is approximated
/// conservatively).
pub(super) fn expression_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            b'\n' | b';' if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    i
}

// ---------------------------------------------------------------------------
// Parsed file model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct ParamDecl {
    pub(super) name: String,
    pub(super) offset: usize,
    pub(super) type_text: String,
}

#[derive(Debug, Clone)]
pub(super) struct FuncDecl {
    pub(super) file: usize,
    pub(super) name: Option<String>,
    pub(super) receiver: Option<String>,
    /// Named receiver parameter (`s` in `func (s *Server) routes()`), kept so
    /// selector receivers can resolve the receiver's declared type.
    pub(super) receiver_param: Option<ParamDecl>,
    pub(super) params: Vec<ParamDecl>,
    pub(super) start: usize,
    pub(super) signature_end: usize,
    pub(super) body_open: Option<usize>,
    pub(super) body_close: Option<usize>,
    /// Generic function or method (`func f[T any](...)` /
    /// `func (s *S[T]) m(...)`): handler resolution fails closed.
    pub(super) generic: bool,
}

#[derive(Debug, Clone)]
pub(super) struct TopVar {
    pub(super) name: String,
    pub(super) offset: usize,
    pub(super) init: Option<(usize, usize)>,
}

#[derive(Debug, Clone)]
pub(super) struct BindingEvent {
    pub(super) offset: usize,
    pub(super) name: String,
    pub(super) depth: usize,
    pub(super) scope_end: usize,
    pub(super) init: Option<(usize, usize)>,
    /// A plain `=`/compound assignment to an existing binding (as opposed to
    /// a declaration). Writes inherit the target binding's scope.
    pub(super) is_write: bool,
}

#[derive(Debug, Clone)]
pub(super) struct ParsedFile {
    pub(super) rel: String,
    pub(super) source: String,
    pub(super) lex: crate::io::go_lex::GoLexed,
    pub(super) lines: LineMap,
    pub(super) package: String,
    pub(super) imports: BTreeMap<String, String>,
    pub(super) funcs: Vec<FuncDecl>,
    pub(super) top_vars: Vec<TopVar>,
    /// Package-level `const` specifications (same shape as `var`).
    pub(super) consts: Vec<TopVar>,
    pub(super) bindings: Vec<BindingEvent>,
    /// Named struct declarations in this file (fields carry declared types).
    pub(super) structs: Vec<StructDecl>,
    /// Non-struct `type X ...` declarations: aliases and named types.
    pub(super) type_aliases: BTreeMap<String, String>,
    /// Names declared as true aliases (`type X = Y`), as opposed to defined
    /// types (`type X Y`).
    pub(super) true_aliases: BTreeSet<String>,
}

impl ParsedFile {
    pub(super) fn masked(&self) -> &str {
        &self.lex.masked
    }

    pub(super) fn citation(&self, start_line: usize, end_line: usize) -> Citation {
        self.lines.citation(&self.rel, start_line, end_line)
    }

    pub(super) fn line_of(&self, offset: usize) -> usize {
        self.lines.line_index(offset)
    }
}

pub(super) fn parse_go_file(rel: String, source: String, file_index: usize) -> ParsedFile {
    let lex = lex_go(&source);
    let lines = LineMap::new(&source);
    let package = scan_package(&lex.masked);
    let imports = scan_imports(&lex);
    let funcs = scan_funcs(&lex.masked, file_index);
    let top_vars = scan_top_decls(&lex.masked, "var");
    let consts = scan_top_decls(&lex.masked, "const");
    let mut bindings = scan_bindings(&lex.masked);
    for func in &funcs {
        for param in func.params.iter().chain(func.receiver_param.iter()) {
            if param.name.is_empty() {
                continue;
            }
            bindings.push(BindingEvent {
                offset: param.offset,
                name: param.name.clone(),
                depth: brace_depth_at(&lex.masked, param.offset),
                scope_end: func.body_close.unwrap_or(lex.masked.len()),
                init: None,
                is_write: false,
            });
        }
    }
    bindings.sort_by_key(|event| event.offset);
    apply_plain_write_scopes(&lex.masked, &mut bindings);
    let mut parsed = ParsedFile {
        rel,
        source,
        lex,
        lines,
        package,
        imports,
        funcs,
        top_vars,
        consts,
        bindings,
        structs: Vec::new(),
        type_aliases: BTreeMap::new(),
        true_aliases: BTreeSet::new(),
    };
    let (structs, type_aliases, true_aliases) = scan_structs(file_index, &parsed);
    parsed.structs = structs;
    parsed.type_aliases = type_aliases;
    parsed.true_aliases = true_aliases;
    parsed
}

fn scan_package(masked: &str) -> String {
    let bytes = masked.as_bytes();
    let mut i = 0usize;
    while i < masked.len() {
        if bytes[i..].starts_with(b"package") {
            let after = i + "package".len();
            if masked[..i]
                .chars()
                .next_back()
                .is_none_or(|ch| !is_go_ident_char(ch))
                && masked[after..]
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace)
                && let Some((name, _)) = ident_at(masked, skip_ws(masked, after))
            {
                return name.to_owned();
            }
        }
        i += 1;
    }
    String::new()
}

pub(super) fn is_go_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Brace nesting depth at `offset` in masked text.
pub(super) fn brace_depth_at(masked: &str, offset: usize) -> usize {
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    for byte in bytes.iter().take(offset.min(bytes.len())) {
        match byte {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth
}

/// Offset of the `}` closing the innermost brace block containing `offset`
/// (or the end of text at top level).
pub(super) fn enclosing_block_end(masked: &str, offset: usize) -> usize {
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    let mut i = offset;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// Offset where a plain `=`/compound assignment binding at `offset` goes out
/// of scope before target resolution: the close of the enclosing brace block.
/// `apply_plain_write_scopes` then extends unconditional writes to the written
/// binding's own scope.
pub(super) fn binding_scope_end(masked: &str, offset: usize) -> usize {
    enclosing_block_end(masked, offset)
}

/// A Go assignment writes an existing binding, whose value persists in that
/// variable's scope rather than the assignment's own block. Resolve every
/// unconditional plain write against the target binding and adopt its scope
/// and brace depth, so later uses after the block/case/loop still see the
/// write. Writes directly inside an `if`/`else` branch are conditional (the
/// branch may not run): they stay scoped to their branch so later uses keep
/// the earlier binding instead of citing a value that may never be assigned.
/// A write inside a func literal only propagates when every enclosing literal
/// is invoked synchronously at its site (a plain IIFE): a `defer`/`go` call,
/// a callback passed as an argument, or a stored literal may run later, never,
/// or concurrently, so the write stays local to the literal.
fn apply_plain_write_scopes(masked: &str, bindings: &mut [BindingEvent]) {
    if !bindings.iter().any(|event| event.is_write) {
        return;
    }
    let conditional = conditional_branch_ranges(masked);
    let literals = func_literal_ranges(masked);
    for i in 0..bindings.len() {
        if !bindings[i].is_write {
            continue;
        }
        let offset = bindings[i].offset;
        if conditional
            .iter()
            .any(|&(open, close)| open < offset && offset < close)
        {
            continue;
        }
        if literals.iter().any(|literal| {
            literal.body_open < offset && offset < literal.body_close && !literal.synchronous
        }) {
            continue;
        }
        let name = bindings[i].name.clone();
        let depth = bindings[i].depth;
        let target = bindings[..i]
            .iter()
            .rev()
            .find(|event| {
                event.name == name
                    && event.offset < offset
                    && offset < event.scope_end
                    && event.depth <= depth
            })
            .map(|event| (event.scope_end, event.depth));
        if let Some((scope_end, target_depth)) = target {
            bindings[i].scope_end = scope_end;
            bindings[i].depth = target_depth;
        }
    }
}

/// Brace ranges `(open, close)` of every `if`/`else` body in the file, used to
/// keep writes inside conditional branches branch-local.
fn conditional_branch_ranges(masked: &str) -> Vec<(usize, usize)> {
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
        match word {
            "if" => {
                if let Some(open) = find_header_body_open(masked, skip_ws(masked, end))
                    && let Some(close) = matching_delim(masked, open, b'{', b'}')
                {
                    ranges.push((open, close));
                }
                i = end;
            }
            "else" => {
                let after = skip_ws(masked, end);
                if bytes.get(after) == Some(&b'{')
                    && let Some(close) = matching_delim(masked, after, b'{', b'}')
                {
                    ranges.push((after, close));
                    i = close + 1;
                    continue;
                }
                i = end;
            }
            _ => i = end,
        }
    }
    ranges
}
