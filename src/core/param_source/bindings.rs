use crate::core::param_key::{BRACE, PAREN};
use crate::core::route_anchor::LiteralSpan;
use std::collections::BTreeSet;

use super::records::{Raw, Syntax};
use super::scan::{LOOKAHEAD, scan, skip_newlines};

/// Right-hand side of a string-constant or default-field binding extracted from
/// comment-stripped source text (issue #211).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConstRhs {
    /// Bound directly to a non-empty string literal.
    Lit(String),
    /// Bound to another identifier (leaf of a scoped member chain).
    Alias(String),
}

/// One extracted constant or default-field binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstBinding {
    /// Identifier name (case-sensitive).
    pub name: String,
    /// Bound literal value or alias target.
    pub rhs: ConstRhs,
}

/// Collected constant, default-fallback, and getter bindings from one or more
/// comment-stripped files or spans (issue #211).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractedBindings {
    pub(super) explicit: Vec<(String, ConstRhs)>,
    pub(super) fallback: Vec<(String, ConstRhs)>,
    pub(super) alias: Vec<(String, String)>,
    pub(super) getters: BTreeSet<String>,
    pub(super) getter_calls: Vec<(String, String)>,
}

impl ExtractedBindings {
    /// Extract bindings from comment-stripped `text` and its string `literals`.
    #[must_use]
    pub fn extract(syntax: Syntax, text: &str, literals: &[LiteralSpan]) -> Self {
        let raw = scan(syntax, text, literals);
        extract_from_raw(syntax, &raw)
    }

    /// Merge another extracted binding set into `self`.
    pub fn merge(&mut self, other: Self) {
        self.explicit.extend(other.explicit);
        self.fallback.extend(other.fallback);
        self.alias.extend(other.alias);
        self.getters.extend(other.getters);
        self.getter_calls.extend(other.getter_calls);
    }

    /// Whether no bindings or getters were collected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.explicit.is_empty()
            && self.fallback.is_empty()
            && self.alias.is_empty()
            && self.getters.is_empty()
            && self.getter_calls.is_empty()
    }

    /// Finalize into flat [`ConstBinding`] entries consumed by
    /// [`param_key::key_anchors_with`].
    #[must_use]
    pub fn into_bindings(self) -> Vec<ConstBinding> {
        let mut bound_names: BTreeSet<&str> = BTreeSet::new();
        for (name, _) in &self.explicit {
            bound_names.insert(name.as_str());
        }
        for (name, _) in &self.fallback {
            bound_names.insert(name.as_str());
        }
        let mut alias_lhs: BTreeSet<&str> = BTreeSet::new();
        for (name, _) in &self.alias {
            alias_lhs.insert(name.as_str());
        }
        let mut fallback_names: BTreeSet<&str> = BTreeSet::new();
        for (name, _) in &self.fallback {
            fallback_names.insert(name.as_str());
        }
        let mut out = Vec::new();
        for (name, rhs) in &self.explicit {
            out.push(ConstBinding {
                name: name.clone(),
                rhs: rhs.clone(),
            });
        }
        for (name, rhs) in &self.fallback {
            out.push(ConstBinding {
                name: name.clone(),
                rhs: rhs.clone(),
            });
        }
        for (name, target) in &self.alias {
            // An unbound config pass-through (`g.hdr = cfg.Hdr`) beside an
            // explicit empty-check default (`if g.hdr == "" { g.hdr = D }`)
            // yields to the default. If `cfg.Hdr` itself IS bound anywhere,
            // both entries remain so `lookup_unique` fails closed.
            if target == name {
                continue;
            }
            if fallback_names.contains(name.as_str())
                && !bound_names.contains(target.as_str())
                && !alias_lhs.contains(target.as_str())
            {
                continue;
            }
            out.push(ConstBinding {
                name: name.clone(),
                rhs: ConstRhs::Alias(target.clone()),
            });
        }
        for (name, method) in &self.getter_calls {
            if method != name && self.getters.contains(method.as_str()) {
                out.push(ConstBinding {
                    name: name.clone(),
                    rhs: ConstRhs::Alias(method.clone()),
                });
            }
        }
        out
    }
}

/// Extract finalized string-constant and simple default-field bindings from
/// comment-stripped `text` (issue #211).
#[must_use]
pub fn extract_const_bindings(
    syntax: Syntax,
    text: &str,
    literals: &[LiteralSpan],
) -> Vec<ConstBinding> {
    ExtractedBindings::extract(syntax, text, literals).into_bindings()
}

/// Words that cannot serve as header-constant identifiers or alias targets.
pub(super) fn is_binding_keyword(word: &str) -> bool {
    matches!(
        word,
        "true"
            | "false"
            | "null"
            | "nil"
            | "none"
            | "None"
            | "Some"
            | "Ok"
            | "Err"
            | "self"
            | "this"
            | "super"
            | "if"
            | "else"
            | "match"
            | "return"
            | "default"
            | "iota"
            | "let"
            | "var"
            | "const"
            | "pub"
            | "priv"
            | "fn"
            | "func"
            | "struct"
            | "enum"
            | "type"
            | "interface"
            | "namespace"
            | "package"
            | "import"
            | "use"
    )
}

pub(super) fn is_upper_const_name(word: &str) -> bool {
    !word.is_empty()
        && word.bytes().any(|b| b.is_ascii_uppercase())
        && word
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

pub(super) fn is_valid_header_literal(text: &str) -> bool {
    !text.is_empty() && !text.contains("${") && !text.contains('\n')
}

pub(super) fn is_rhs_end(token: Option<&Raw<'_>>) -> bool {
    matches!(
        token,
        None | Some(
            Raw::Newline | Raw::Semicolon | Raw::Comma | Raw::Closer(_) | Raw::Word("else")
        )
    )
}

/// Parse a literal or scoped identifier RHS starting at `tokens[at]` (skipping
/// leading newlines). Rejects calls (except optional `.clone()` in Rust/Blood),
/// indexing, and compound expressions.
pub(super) fn parse_binding_rhs(
    syntax: Syntax,
    tokens: &[Raw<'_>],
    at: usize,
) -> Option<(ConstRhs, usize)> {
    let at = skip_newlines(tokens, at);
    match tokens.get(at)? {
        Raw::Literal(val) => {
            if is_valid_header_literal(val) && is_rhs_end(tokens.get(at + 1)) {
                Some((ConstRhs::Lit((*val).to_owned()), at + 1))
            } else {
                None
            }
        }
        Raw::Word(first) => {
            if is_binding_keyword(first) {
                return None;
            }
            let mut last = *first;
            let mut cur = at + 1;
            let allow_clone = matches!(syntax, Syntax::Blood | Syntax::Rust);
            while let Some(&[Raw::Scope, Raw::Word(next)]) = tokens.get(cur..cur + 2) {
                if allow_clone
                    && next == "clone"
                    && tokens.get(cur + 2..cur + 4)
                        == Some(&[Raw::Opener(PAREN), Raw::Closer(PAREN)])
                {
                    cur += 4;
                    break;
                }
                if is_binding_keyword(next) {
                    return None;
                }
                last = next;
                cur += 2;
            }
            if is_rhs_end(tokens.get(cur)) && !is_binding_keyword(last) {
                Some((ConstRhs::Alias(last.to_owned()), cur))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Parse a zero-argument getter call (`a.b.method()` or `method()`) at `tokens[at]`.
pub(super) fn parse_getter_call<'a>(tokens: &[Raw<'a>], at: usize) -> Option<(&'a str, usize)> {
    let at = skip_newlines(tokens, at);
    let &Raw::Word(first) = tokens.get(at)? else {
        return None;
    };
    if is_binding_keyword(first) {
        return None;
    }
    let mut last = first;
    let mut cur = at + 1;
    while let Some(&[Raw::Scope, Raw::Word(next)]) = tokens.get(cur..cur + 2) {
        last = next;
        cur += 2;
    }
    if tokens.get(cur..cur + 2) == Some(&[Raw::Opener(PAREN), Raw::Closer(PAREN)])
        && is_rhs_end(tokens.get(cur + 2))
        && !is_binding_keyword(last)
    {
        Some((last, cur + 2))
    } else {
        None
    }
}

/// Skip an optional type annotation between a declared identifier and `=`.
pub(super) fn find_decl_assign(tokens: &[Raw<'_>], mut at: usize) -> Option<usize> {
    let limit = tokens.len().min(at + 24);
    while at < limit {
        match tokens[at] {
            Raw::Assign => return Some(at),
            Raw::Newline | Raw::Semicolon | Raw::Comma | Raw::Opener(BRACE) | Raw::Closer(_) => {
                return None;
            }
            _ => at += 1,
        }
    }
    None
}

/// If `tokens[at..]` is a scoped identifier ending right before `=`, return its
/// leaf word and the index of `=`.
pub(super) fn parse_assign_target<'a>(tokens: &[Raw<'a>], at: usize) -> Option<(&'a str, usize)> {
    let &Raw::Word(first) = tokens.get(at)? else {
        return None;
    };
    if is_binding_keyword(first) {
        return None;
    }
    let mut last = first;
    let mut cur = at + 1;
    while let Some(&[Raw::Scope, Raw::Word(next)]) = tokens.get(cur..cur + 2) {
        last = next;
        cur += 2;
    }
    if tokens.get(cur) == Some(&Raw::Assign) && !is_binding_keyword(last) {
        Some((last, cur))
    } else {
        None
    }
}

/// Whether `tokens[at..brace]` ends with an empty-string check:
/// `x == ""`, `len(x) == 0`, or `x.is_empty()`.
pub(super) fn is_empty_check(tokens: &[Raw<'_>], start: usize, brace: usize) -> bool {
    let cond = &tokens[start..brace];
    let last_non_nl = cond.iter().rposition(|t| *t != Raw::Newline);
    let Some(end) = last_non_nl else {
        return false;
    };
    if end >= 1 && cond[end] == Raw::Literal("") && cond[end - 1] == Raw::Symbol {
        return true;
    }
    if end >= 2
        && cond[end] == Raw::Closer(PAREN)
        && cond[end - 1] == Raw::Opener(PAREN)
        && cond[end - 2] == Raw::Word("is_empty")
    {
        return true;
    }
    if end >= 1 && cond[end] == Raw::Word("0") && cond[end - 1] == Raw::Symbol {
        return cond.contains(&Raw::Word("len"));
    }
    false
}

/// Index of the matching closing brace for the `Raw::Opener(BRACE)` at `open`.
pub(super) fn matching_brace(tokens: &[Raw<'_>], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate().skip(open).take(LOOKAHEAD) {
        match token {
            Raw::Opener(BRACE) => depth += 1,
            Raw::Closer(BRACE) => {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

/// Extract constants, config defaults, aliases, and simple `str` getters from
/// scanned tokens.
pub(super) fn extract_from_raw(syntax: Syntax, tokens: &[Raw<'_>]) -> ExtractedBindings {
    let mut out = ExtractedBindings::default();
    let mut go_block_stack: Vec<bool> = Vec::new();
    let mut brace_depth = 0usize;
    let mut at = 0;

    while at < tokens.len() {
        let prev = at.checked_sub(1).map(|i| tokens[i]);
        let stmt_start = matches!(
            prev,
            None | Some(Raw::Newline | Raw::Semicolon | Raw::Opener(BRACE))
        ) || (go_block_stack.last() == Some(&true)
            && matches!(
                prev,
                Some(Raw::Opener(PAREN) | Raw::Newline | Raw::Semicolon)
            ));

        match tokens[at] {
            Raw::Opener(BRACE) => {
                brace_depth += 1;
                go_block_stack.push(false);
                at += 1;
                continue;
            }
            Raw::Opener(PAREN) => {
                let is_go_decl =
                    syntax == Syntax::Go && matches!(prev, Some(Raw::Word("const" | "var")));
                go_block_stack.push(is_go_decl);
                at += 1;
                continue;
            }
            Raw::Opener(_) => {
                go_block_stack.push(false);
                at += 1;
                continue;
            }
            Raw::Closer(BRACE) => {
                brace_depth = brace_depth.saturating_sub(1);
                go_block_stack.pop();
                at += 1;
                continue;
            }
            Raw::Closer(_) => {
                go_block_stack.pop();
                at += 1;
                continue;
            }
            _ => {}
        }

        // Go grouped `const ( ... )` / `var ( ... )` entry.
        if syntax == Syntax::Go
            && go_block_stack.last() == Some(&true)
            && stmt_start
            && let Raw::Word(name) = tokens[at]
            && !is_binding_keyword(name)
            && let Some(eq) = find_decl_assign(tokens, at + 1)
            && let Some((rhs, next)) = parse_binding_rhs(syntax, tokens, eq + 1)
        {
            out.explicit.push((name.to_owned(), rhs));
            at = next;
            continue;
        }

        // Explicit `const` / `var` / `static` / `final` / `val` declarations.
        if let Raw::Word(kw) = tokens[at] {
            // Go `if <empty check> { target = rhs }`.
            if syntax == Syntax::Go && kw == "if" && stmt_start {
                if let Some(open) = tokens[at + 1..]
                    .iter()
                    .take(32)
                    .position(|t| *t == Raw::Opener(BRACE))
                {
                    let open = at + 1 + open;
                    if is_empty_check(tokens, at + 1, open)
                        && let Some(close) = matching_brace(tokens, open)
                    {
                        let inner_start = skip_newlines(tokens, open + 1);
                        if let Some((target, eq)) = parse_assign_target(tokens, inner_start)
                            && let Some((rhs, end)) = parse_binding_rhs(syntax, tokens, eq + 1)
                        {
                            let after = skip_newlines(tokens, end);
                            if after == close
                                || (tokens.get(after) == Some(&Raw::Semicolon)
                                    && skip_newlines(tokens, after + 1) == close)
                            {
                                out.fallback.push((target.to_owned(), rhs));
                                at = close + 1;
                                continue;
                            }
                        }
                    }
                }
                at += 1;
                continue;
            }

            // Blood `let <name> [: type] = if <empty check> { <rhs> } else { ... }`.
            if matches!(syntax, Syntax::Blood | Syntax::Rust)
                && kw == "let"
                && stmt_start
                && let Some(&Raw::Word(name)) = tokens.get(at + 1)
                && !is_binding_keyword(name)
                && let Some(eq) = find_decl_assign(tokens, at + 2)
            {
                let rhs_start = skip_newlines(tokens, eq + 1);
                if tokens.get(rhs_start) == Some(&Raw::Word("if"))
                    && let Some(open) = tokens[rhs_start + 1..]
                        .iter()
                        .take(32)
                        .position(|t| *t == Raw::Opener(BRACE))
                {
                    let open = rhs_start + 1 + open;
                    if is_empty_check(tokens, rhs_start + 1, open)
                        && let Some(close) = matching_brace(tokens, open)
                        && let Some((rhs, end)) = parse_binding_rhs(syntax, tokens, open + 1)
                    {
                        let after = skip_newlines(tokens, end);
                        if after == close {
                            out.fallback.push((name.to_owned(), rhs));
                            at = close + 1;
                            continue;
                        }
                    }
                } else if let Some((rhs, next)) = parse_binding_rhs(syntax, tokens, rhs_start) {
                    if let ConstRhs::Alias(target) = rhs {
                        if target != name {
                            out.alias.push((name.to_owned(), target));
                        }
                    } else {
                        out.explicit.push((name.to_owned(), rhs));
                    }
                    at = next;
                    continue;
                } else if let Some((method, next)) = parse_getter_call(tokens, rhs_start) {
                    out.getter_calls.push((name.to_owned(), method.to_owned()));
                    at = next;
                    continue;
                }
            }

            // Blood `fn [Type.]<name>(...) -> str { <field_or_const>[.clone()] }`
            // or `fn <name>() -> str { <x>.with { ... => <y>.<name>() } }`.
            if syntax == Syntax::Blood && kw == "fn" {
                let mut cur = at + 1;
                let mut last_name = None;
                while let Some(&Raw::Word(part)) = tokens.get(cur) {
                    last_name = Some(part);
                    cur += 1;
                    if tokens.get(cur) == Some(&Raw::Scope) {
                        cur += 1;
                    } else {
                        break;
                    }
                }
                if let Some(method_name) = last_name
                    && !is_binding_keyword(method_name)
                    && let Some(open) = tokens[cur..]
                        .iter()
                        .take(32)
                        .position(|t| *t == Raw::Opener(BRACE))
                {
                    let sig = &tokens[cur..cur + open];
                    let returns_str = sig
                        .windows(2)
                        .any(|pair| pair == [Raw::Symbol, Raw::Word("str")]);
                    let open = cur + open;
                    if returns_str && let Some(close) = matching_brace(tokens, open) {
                        let body_start = skip_newlines(tokens, open + 1);
                        let body_start = if tokens.get(body_start) == Some(&Raw::Word("return")) {
                            body_start + 1
                        } else {
                            body_start
                        };
                        if let Some((rhs, end)) = parse_binding_rhs(syntax, tokens, body_start)
                            && skip_newlines(tokens, end) == close
                        {
                            out.getters.insert(method_name.to_owned());
                            match rhs {
                                ConstRhs::Lit(_) => {
                                    out.explicit.push((method_name.to_owned(), rhs));
                                }
                                ConstRhs::Alias(target) if target != method_name => {
                                    out.alias.push((method_name.to_owned(), target));
                                }
                                ConstRhs::Alias(_) => {}
                            }
                        } else {
                            // Forwarding wrapper: `gate.with { mut g => g.passcode_header() }`
                            let body = &tokens[body_start..close];
                            let forwards_self = body.windows(4).any(|w| {
                                matches!(
                                    w,
                                    [
                                        Raw::Scope,
                                        Raw::Word(called),
                                        Raw::Opener(PAREN),
                                        Raw::Closer(PAREN)
                                    ] if *called == method_name
                                )
                            });
                            if forwards_self {
                                out.getters.insert(method_name.to_owned());
                            }
                        }
                    }
                }
                at += 1;
                continue;
            }

            // General `const` declarations.
            if kw == "const"
                && !matches!(prev, Some(Raw::Scope))
                && let Some(&Raw::Word(next_word)) = tokens.get(at + 1)
            {
                let name_idx = if matches!(syntax, Syntax::Kotlin | Syntax::Csharp)
                    && matches!(next_word, "val" | "string")
                {
                    at + 2
                } else {
                    at + 1
                };
                if let Some(&Raw::Word(name)) = tokens.get(name_idx)
                    && !is_binding_keyword(name)
                    && let Some(eq) = find_decl_assign(tokens, name_idx + 1)
                    && let Some((rhs, next)) = parse_binding_rhs(syntax, tokens, eq + 1)
                {
                    out.explicit.push((name.to_owned(), rhs));
                    at = next;
                    continue;
                }
            }

            // Go `var` single declaration.
            if syntax == Syntax::Go
                && kw == "var"
                && let Some(&Raw::Word(name)) = tokens.get(at + 1)
                && !is_binding_keyword(name)
                && let Some(eq) = find_decl_assign(tokens, at + 2)
                && let Some((rhs, next)) = parse_binding_rhs(syntax, tokens, eq + 1)
            {
                out.explicit.push((name.to_owned(), rhs));
                at = next;
                continue;
            }

            // Rust `static NAME: &str = "..."`.
            if syntax == Syntax::Rust
                && kw == "static"
                && let Some(&Raw::Word(name)) = tokens.get(at + 1)
                && !is_binding_keyword(name)
                && let Some(eq) = find_decl_assign(tokens, at + 2)
                && let Some((rhs, next)) = parse_binding_rhs(syntax, tokens, eq + 1)
            {
                out.explicit.push((name.to_owned(), rhs));
                at = next;
                continue;
            }

            // Kotlin `val NAME [: String] = "..."` (when not preceded by `const`).
            if syntax == Syntax::Kotlin
                && kw == "val"
                && prev != Some(Raw::Word("const"))
                && let Some(&Raw::Word(name)) = tokens.get(at + 1)
                && !is_binding_keyword(name)
                && is_upper_const_name(name)
                && let Some(eq) = find_decl_assign(tokens, at + 2)
                && let Some((rhs, next)) = parse_binding_rhs(syntax, tokens, eq + 1)
            {
                out.explicit.push((name.to_owned(), rhs));
                at = next;
                continue;
            }

            // Java `final String NAME = "..."` / C# `readonly string NAME = "..."`.
            if matches!(syntax, Syntax::Java | Syntax::Csharp)
                && matches!(kw, "final" | "readonly")
                && let Some(&Raw::Word(ty)) = tokens.get(at + 1)
                && matches!(ty, "String" | "string")
                && let Some(&Raw::Word(name)) = tokens.get(at + 2)
                && !is_binding_keyword(name)
                && let Some(eq) = find_decl_assign(tokens, at + 3)
                && let Some((rhs, next)) = parse_binding_rhs(syntax, tokens, eq + 1)
            {
                out.explicit.push((name.to_owned(), rhs));
                at = next;
                continue;
            }

            // PHP `define("NAME", "VALUE")`.
            if syntax == Syntax::Php
                && kw == "define"
                && let Some(
                    [
                        Raw::Opener(PAREN),
                        Raw::Literal(name),
                        Raw::Comma,
                        Raw::Literal(val),
                        Raw::Closer(PAREN),
                        ..,
                    ],
                ) = tokens.get(at + 1..)
                && is_valid_header_literal(val)
                && !name.is_empty()
            {
                out.explicit
                    .push(((*name).to_owned(), ConstRhs::Lit((*val).to_owned())));
                at += 6;
                continue;
            }
        }

        // Blood struct field default: `[pub|priv] name: str = <rhs>`.
        if syntax == Syntax::Blood
            && let [
                Raw::Word(name),
                Raw::Colon,
                Raw::Word("str"),
                Raw::Assign,
                ..,
            ] = tokens[at..]
            && !is_binding_keyword(name)
            && let Some((rhs, next)) = parse_binding_rhs(syntax, tokens, at + 4)
        {
            out.explicit.push((name.to_owned(), rhs));
            at = next;
            continue;
        }

        // Python `UPPER_NAME = "..."` or `NAME: str = "..."`.
        if syntax == Syntax::Python
            && stmt_start
            && let Raw::Word(name) = tokens[at]
            && !is_binding_keyword(name)
        {
            let typed_str = matches!(
                tokens.get(at + 1..at + 4),
                Some([Raw::Colon, Raw::Word("str"), Raw::Assign])
            );
            if typed_str && let Some((rhs, next)) = parse_binding_rhs(syntax, tokens, at + 4) {
                out.explicit.push((name.to_owned(), rhs));
                at = next;
                continue;
            }
            if is_upper_const_name(name)
                && tokens.get(at + 1) == Some(&Raw::Assign)
                && let Some((rhs, next)) = parse_binding_rhs(syntax, tokens, at + 2)
            {
                out.explicit.push((name.to_owned(), rhs));
                at = next;
                continue;
            }
        }

        // Ruby `CONST_NAME = "..."` (starts with uppercase ASCII letter).
        if syntax == Syntax::Ruby
            && stmt_start
            && let Raw::Word(name) = tokens[at]
            && name.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
            && !is_binding_keyword(name)
            && tokens.get(at + 1) == Some(&Raw::Assign)
            && let Some((rhs, next)) = parse_binding_rhs(syntax, tokens, at + 2)
        {
            out.explicit.push((name.to_owned(), rhs));
            at = next;
            continue;
        }

        // Go struct literal field assignment `field: ident` (alias only).
        if syntax == Syntax::Go
            && brace_depth > 0
            && matches!(prev, Some(Raw::Opener(BRACE) | Raw::Comma | Raw::Newline))
            && let [Raw::Word(field), Raw::Colon, ..] = tokens[at..]
            && !is_binding_keyword(field)
            && let Some((ConstRhs::Alias(target), next)) = parse_binding_rhs(syntax, tokens, at + 2)
        {
            if target != field {
                out.alias.push((field.to_owned(), target));
            }
            at = next;
            continue;
        }

        // Simple scoped or local assignment: `g.passcodeHeader = cfg.PasscodeHeader`,
        // `hdr := defaultPasscodeHeader`, `g.passcode_header = DEFAULT`.
        if stmt_start
            && let Some((target, eq)) = parse_assign_target(tokens, at)
            && matches!(
                syntax,
                Syntax::Go | Syntax::Blood | Syntax::Rust | Syntax::JavaScript
            )
        {
            // Skip `req.headers.x = ...` assignments (handled by leave_out_other_requests).
            if let Some((rhs, next)) = parse_binding_rhs(syntax, tokens, eq + 1) {
                match rhs {
                    ConstRhs::Alias(alias_target) => {
                        if alias_target != target {
                            out.alias.push((target.to_owned(), alias_target));
                        }
                        at = next;
                        continue;
                    }
                    ConstRhs::Lit(_) if matches!(syntax, Syntax::Go) => {
                        out.explicit.push((target.to_owned(), rhs));
                        at = next;
                        continue;
                    }
                    ConstRhs::Lit(_) => {}
                }
            }
        }

        at += 1;
    }

    out
}
