use crate::core::fragment::ParameterLocation;
use crate::core::param_key::{
    self, BRACE, BRACKET, BindingRhs, Form, PAREN, Pattern, Shape, Token,
};
use crate::core::route_anchor::LiteralSpan;

use super::bindings::{ConstBinding, ConstRhs, ExtractedBindings};
use super::classify::{Ids, classify, forms};
use super::records::{BLOOD_READERS, Raw, Syntax, WRITTEN_OUT};
use super::scan::{argument, opens, read, skip_newlines};

/// The calls that set a header of the response, in their first argument. A call
/// on a receiver that may as well be an outgoing request is left out.
pub(super) const fn header_setters(syntax: Syntax) -> &'static [&'static str] {
    match syntax {
        Syntax::Go => &[
            ". Header ( ) . Set (",
            ". Header ( ) . Add (",
            // Gin.
            "c . Header (",
            "ctx . Header (",
        ],
        Syntax::JavaScript => &[
            "res . set (",
            "res . header (",
            "res . append (",
            "res . setHeader (",
            "res . appendHeader (",
            "res . headers . set (",
            "res . headers . append (",
            "response . set (",
            "response . header (",
            "response . append (",
            "response . setHeader (",
            "response . appendHeader (",
            "response . headers . set (",
            "response . headers . append (",
            "res . status ( _ ) . set (",
            "res . status ( _ ) . header (",
            // Fastify, Hono, Koa.
            "reply . header (",
            "c . header (",
            "ctx . set (",
        ],
        Syntax::Python => &["response . headers . append (", "response . set_header ("],
        // Actix.
        Syntax::Rust => &[". insert_header ( (", ". append_header ( ("],
        Syntax::Java => &[
            "response . setHeader (",
            "response . addHeader (",
            "res . setHeader (",
            "res . addHeader (",
            "resp . setHeader (",
            "resp . addHeader (",
            // Spring, JAX-RS.
            "ResponseEntity . ok ( ) . header (",
            "ResponseEntity . status ( _ ) . header (",
            "Response . ok ( ) . header (",
            "Response . status ( _ ) . header (",
        ],
        Syntax::Kotlin => &[
            "response . setHeader (",
            "response . addHeader (",
            "ResponseEntity . ok ( ) . header (",
            "ResponseEntity . status ( _ ) . header (",
            // Ktor.
            "call . response . header (",
            "call . response . headers . append (",
        ],
        Syntax::Csharp => &[
            "Response . Headers . Append (",
            "Response . Headers . Add (",
        ],
        Syntax::Php => &[
            "response . header (",
            "response ( ) . header (",
            "response ( _ , _ ) . header (",
            "response . headers . set (",
        ],
        Syntax::Ruby => &["response . set_header (", "response . add_header ("],
        Syntax::Blood => &[". with_header (", ". with_added_header ("],
    }
}

/// The calls that read a request's header, other than those of [`forms`].
pub(super) const fn request_header_calls(syntax: Syntax) -> &'static [&'static str] {
    match syntax {
        // Gin, Echo.
        Syntax::Go => &[
            ". Request . Header . Get (",
            ". Request ( ) . Header . Get (",
        ],
        Syntax::Kotlin => &["call . request . header ("],
        // A handler's `HeaderMap`. A response's is `headers()`.
        Syntax::Rust => &["headers . get ("],
        Syntax::Blood => &["request_header ( _ , _ ,", "api_key_header ( _ , _ ,"],
        _ => &[],
    }
}

/// The calls of [`calls`] whose receiver may be another service's response.
/// They read a parameter, but do not show that a route reads a credential.
pub(super) const fn any_receiver(syntax: Syntax) -> &'static [&'static str] {
    match syntax {
        Syntax::Go => &[". Header . Get ("],
        Syntax::Java | Syntax::Kotlin => &[". getHeader ("],
        _ => &[],
    }
}

/// Location id for response-header setters (`HeaderUse::Set`), kept isolated
/// from `ParameterLocation::Header` (`HeaderUse::Read`), mirroring Lean's
/// location separation (3 vs 2).
pub(super) const HEADER_SET_LOCATION: u64 = 100;

/// Leaves out every name that no value follows: `response.header("X")` reads the
/// header, often of another service's response. In Blood, direct field values
/// of `Header { name: "...", value: "..." }` (at depth 0 of the literal) are
/// preserved so reversed field order (`Header { value: "1", name: "Retry-After" }`)
/// and multiline literals without trailing commas remain intact.
pub(super) fn leave_out_getters(syntax: Syntax, tokens: &mut [Raw<'_>]) {
    let mut groups: Vec<bool> = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        match tokens[at] {
            Raw::Opener(BRACE) => {
                let is_blood_header =
                    syntax == Syntax::Blood && at > 0 && tokens[at - 1] == Raw::Word("Header");
                groups.push(is_blood_header);
            }
            Raw::Opener(_) => groups.push(false),
            Raw::Closer(_) => {
                groups.pop();
            }
            Raw::Literal(_) => {
                let in_header_field = groups.last() == Some(&true) && {
                    let mut back = tokens[..at]
                        .iter()
                        .rev()
                        .filter(|token| **token != Raw::Newline);
                    matches!(
                        (back.next(), back.next()),
                        (Some(Raw::Colon), Some(Raw::Word("name" | "value")))
                    )
                };
                if !in_header_field {
                    let mut rest = tokens[at + 1..]
                        .iter()
                        .filter(|token| **token != Raw::Newline);
                    let has_value = rest.next() == Some(&Raw::Comma)
                        && !matches!(rest.next(), None | Some(Raw::Closer(_)));
                    if !has_value {
                        tokens[at] = Raw::Symbol;
                    }
                }
            }
            _ => {}
        }
        at += 1;
    }
}

/// What holds the request that a handler answers. In `resp.request.headers` it is
/// a request that the code itself sent.
pub(super) const REQUEST_OWNERS: [&str; 10] = [
    "c",
    "ctx",
    "context",
    "httpcontext",
    "exchange",
    "call",
    "event",
    "flask",
    "this",
    "self",
];

/// Whether `word` starts a statement that deletes what follows it.
pub(super) fn deletion(syntax: Syntax, word: &str, next: Option<&Raw<'_>>) -> bool {
    match syntax {
        Syntax::Python => word == "del",
        Syntax::JavaScript => word == "delete" && matches!(next, Some(Raw::Word(_))),
        Syntax::Php => word == "unset",
        _ => false,
    }
}

/// Whether the word at `at` is a request that belongs to something else, such as
/// the `request` of `resp.request`. The words before it have been judged.
pub(super) fn foreign_request(syntax: Syntax, tokens: &[Raw<'_>], at: usize) -> bool {
    let Raw::Word(word) = tokens[at] else {
        return false;
    };
    let before = |back: usize| at.checked_sub(back).map(|at| tokens[at]);
    if !["r", "req", "request"].contains(&word.to_ascii_lowercase().as_str())
        || before(1) != Some(Raw::Scope)
    {
        return false;
    }
    let Some(Raw::Word(owner)) = before(2) else {
        return true;
    };
    // `http.Request.header(req, "X")` names a type; its argument has been judged.
    let blood = syntax == Syntax::Blood
        && ((owner, word) == BLOOD_MOUNTED || (owner, word) == (WRITTEN_OUT, "Request"));
    !blood && !REQUEST_OWNERS.contains(&owner.to_ascii_lowercase().as_str())
}

/// The request in Blood's `r: http.At<R>`, the parameter of a mounted handler. No
/// response of `pkg/http` has such a field.
pub(super) const BLOOD_MOUNTED: (&str, &str) = ("r", "req");

/// What a handler calls the parts of its request that it passes on.
pub(super) const BLOOD_REQUEST_PARTS: [&str; 6] = ["req", "request", "wire", "head", "rx", "raw"];

/// Leaves out the keys that Blood's readers take from anything but the handler's
/// own request, as in `http.header_str(resp.req, rx, "X-Key")`.
pub(super) fn leave_out_foreign_arguments(tokens: &mut [Raw<'_>]) {
    for at in 0..tokens.len() {
        // The key is first where it has been written out, and else the last.
        let (start, before, mounted) = if tokens[at] == Raw::Word(WRITTEN_OUT) {
            let Some((reader, len)) = BLOOD_READERS
                .iter()
                .find_map(|reader| Some((reader, opens(reader.path, &tokens[at + 1..])?)))
            else {
                continue;
            };
            let mounted = reader.path.starts_with(". At ");
            let Some(first_non_key) = argument(tokens, at + 1 + len, 1) else {
                continue;
            };
            (first_non_key.saturating_sub(1), reader.before, mounted)
        } else if matches!(tokens[at], Raw::Word("request_header" | "api_key_header"))
            && tokens.get(at + 1) == Some(&Raw::Opener(PAREN))
            && (at < 2 || tokens[at - 2] != Raw::Word(WRITTEN_OUT))
        {
            (at + 1, 2, false)
        } else {
            continue;
        };
        // `start` is the token before the first argument: a bracket or a comma.
        let mut end = start;
        let own = (0..before).all(|_| {
            own_request(tokens, end + 1, mounted).is_some_and(|next| {
                end = next;
                matches!(tokens.get(end), Some(Raw::Comma | Raw::Closer(PAREN)))
            })
        });
        if !own {
            tokens[at] = Raw::Symbol;
        }
    }
}

/// Where the handler's own request, or a part of it, that starts at `at` ends:
/// `req`, `req.wire()`, `self.req.head`, `r.req.rx.view_of()`. Anything after it
/// but the end of the argument makes it something else. `mounted`
/// allows the whole of `r: http.At<R>`.
pub(super) fn own_request(tokens: &[Raw<'_>], at: usize, mounted: bool) -> Option<usize> {
    let mut at = skip_newlines(tokens, at);
    let &Raw::Word(root) = tokens.get(at)? else {
        return None;
    };
    let member = |at: usize| match tokens.get(at..at + 2)? {
        [Raw::Scope, Raw::Word(word)] => Some(*word),
        _ => None,
    };
    let next = member(at + 1);
    at += if next.is_some_and(|word| {
        (root, word) == BLOOD_MOUNTED
            || (["req", "request"].contains(&word) && REQUEST_OWNERS.contains(&root))
    }) {
        3
    } else if BLOOD_REQUEST_PARTS.contains(&root)
        // `At.wire` and `At.head`.
        || (root == BLOOD_MOUNTED.0 && (matches!(next, Some("wire" | "head")) || mounted))
    {
        1
    } else {
        return None;
    };
    loop {
        at = skip_newlines(tokens, at);
        match member(at) {
            Some("wire" | "head" | "rx" | "view_of") => at += 2,
            _ => return Some(at),
        }
        if tokens.get(at..at + 2) == Some(&[Raw::Opener(PAREN), Raw::Closer(PAREN)]) {
            at += 2;
        }
    }
}

/// Leaves out what reads no header of the handler's request: an assignment to a
/// header, a deletion, and any request that belongs to something else.
pub(super) fn leave_out_other_requests(syntax: Syntax, tokens: &mut [Raw<'_>]) {
    if syntax == Syntax::Blood {
        leave_out_foreign_arguments(tokens);
    }
    let mut deletes = false;
    for at in 0..tokens.len() {
        let before = |back: usize| at.checked_sub(back).map(|at| tokens[at]);
        let after = |ahead: usize| tokens.get(at + ahead);
        let member = before(1) == Some(Raw::Scope);
        let owner = match before(2) {
            Some(Raw::Word(owner)) if member => owner.to_ascii_lowercase(),
            _ => String::new(),
        };
        let leave_out = match tokens[at] {
            Raw::Newline | Raw::Semicolon => {
                deletes = false;
                false
            }
            // Not a handler that is called `delete`.
            Raw::Word(word) if !member && deletion(syntax, word, after(1)) => {
                deletes = true;
                false
            }
            // request.headers["X"] = key
            Raw::Literal(_) => {
                after(1) == Some(&Raw::Closer(BRACKET)) && after(2) == Some(&Raw::Assign)
            }
            Raw::Word(_) if member && after(1) == Some(&Raw::Assign) => true,
            // Axum's `parts.headers` in an extractor. A response has `headers()`.
            Raw::Word("headers") if syntax == Syntax::Rust => {
                member && after(1) == Some(&Raw::Scope) && owner != "parts"
            }
            _ => foreign_request(syntax, tokens, at),
        };
        if leave_out || deletes {
            tokens[at] = Raw::Symbol;
        }
    }
}

/// What a call that names a header does with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderUse {
    /// Sets it on the response.
    Set,
    /// Reads it from the request.
    Read,
}

/// Whether comment-stripped `text` has a call that uses the header `name` in
/// this way, or `other`, the answer of the older rule, holds. Header names are
/// compared without regard to case.
///
/// Extracts constant and default-field bindings directly from `text` (so
/// single-span checks work without filesystem access). Use
/// [`header_anchors_with`] when cross-file bindings have been gathered by
/// `CitationReader`.
#[must_use]
pub fn header_anchors(
    syntax: Syntax,
    text: &str,
    literals: &[LiteralSpan],
    name: &str,
    header_use: HeaderUse,
    other: bool,
) -> bool {
    let bindings = if header_use == HeaderUse::Read {
        ExtractedBindings::extract(syntax, text, literals).into_bindings()
    } else {
        Vec::new()
    };
    header_anchors_with(syntax, text, literals, name, header_use, other, &bindings)
}

/// Whether comment-stripped Go tokens contain `http.SetCookie(w, cookie)`
/// (not preceded by a scope operator such as `pkg.http.SetCookie`, even across
/// newlines). Allows newlines after `.` (e.g. `http.\nSetCookie(w, c)`) while
/// rejecting newlines before `(` per Go automatic semicolon insertion.
pub(super) fn has_go_set_cookie(tokens: &[Raw<'_>]) -> bool {
    for at in 0..tokens.len() {
        if tokens[at] != Raw::Word("http") {
            continue;
        }
        let prev = tokens[..at]
            .iter()
            .rev()
            .find(|token| **token != Raw::Newline);
        if prev == Some(&Raw::Scope) {
            continue;
        }
        let dot = skip_newlines(tokens, at + 1);
        if tokens.get(dot) != Some(&Raw::Scope) {
            continue;
        }
        let callee = skip_newlines(tokens, dot + 1);
        if tokens.get(callee) != Some(&Raw::Word("SetCookie")) {
            continue;
        }
        // No skip_newlines before `(`: Go inserts a semicolon at line end.
        if tokens.get(callee + 1) != Some(&Raw::Opener(PAREN)) {
            continue;
        }
        if let Some(second) = argument(tokens, callee + 2, 1)
            && !matches!(tokens.get(second), None | Some(Raw::Closer(PAREN)))
        {
            return true;
        }
    }
    false
}

/// Like [`header_anchors`], resolving constant and default-field header names
/// for [`HeaderUse::Read`] through `bindings` (issues #210 and #211).
///
/// For [`HeaderUse::Set`], `bindings` is ignored so unbound struct-literal
/// identifiers in `Header { name: hdr, value: "1" }` fail closed and bindings
/// gathered for request readers never widen response-header checks.
#[must_use]
pub fn header_anchors_with(
    syntax: Syntax,
    text: &str,
    literals: &[LiteralSpan],
    name: &str,
    header_use: HeaderUse,
    other: bool,
    bindings: &[ConstBinding],
) -> bool {
    let mut raw = read(syntax, text, literals);
    if header_use == HeaderUse::Set
        && syntax == Syntax::Go
        && name.eq_ignore_ascii_case("set-cookie")
        && has_go_set_cookie(&raw)
    {
        return true;
    }
    match header_use {
        HeaderUse::Set => leave_out_getters(syntax, &mut raw),
        HeaderUse::Read => leave_out_other_requests(syntax, &mut raw),
    }
    let mut ids = Ids::new(true, false);
    let location = match header_use {
        HeaderUse::Set => HEADER_SET_LOCATION,
        HeaderUse::Read => ParameterLocation::Header as u64,
    };
    let call = |ids: &mut Ids, opening: &str| Form {
        opening: ids.opening(opening),
        shape: Shape::Argument,
        location,
        annotates: false,
    };
    // Each use has a table and location of its own, so that setting a header
    // is never evidence of reading it and vice versa.
    let table = match header_use {
        HeaderUse::Set => {
            let mut table: Vec<Form> = header_setters(syntax)
                .iter()
                .map(|opening| call(&mut ids, opening))
                .collect();
            if syntax == Syntax::Blood {
                table.push(Form {
                    opening: ids.opening("Header {"),
                    shape: Shape::LabelledWith(ids.word_id("name"), ids.word_id("value")),
                    location: HEADER_SET_LOCATION,
                    annotates: false,
                });
            }
            table
        }
        HeaderUse::Read => {
            let any: Vec<Vec<Pattern>> = any_receiver(syntax)
                .iter()
                .map(|opening| ids.opening(opening))
                .collect();
            let mut table = forms(syntax, &raw, &mut ids);
            table.retain(|form| !any.contains(&form.opening));
            table.extend(
                request_header_calls(syntax)
                    .iter()
                    .map(|opening| call(&mut ids, opening)),
            );
            if matches!(syntax, Syntax::Java | Syntax::Kotlin) {
                for request in ["request", "req", "httpRequest", "servletRequest"] {
                    table.push(call(&mut ids, &format!("{request} . getHeader (")));
                }
            }
            table
        }
    };
    let tokens: Vec<Token> = classify(syntax, &raw)
        .iter()
        .map(|lexeme| ids.token(lexeme))
        .collect();
    let encoded_bindings: Vec<(u64, BindingRhs)> = if header_use == HeaderUse::Read {
        bindings
            .iter()
            .map(|binding| {
                let key = ids.word_id(&binding.name);
                let rhs = match &binding.rhs {
                    ConstRhs::Lit(val) => BindingRhs::Lit(ids.literal_id(val)),
                    ConstRhs::Alias(target) => BindingRhs::Alias(ids.word_id(target)),
                };
                (key, rhs)
            })
            .collect()
    } else {
        Vec::new()
    };
    param_key::key_anchors_with(
        &encoded_bindings,
        &table,
        location,
        ids.literal_id(name),
        other,
        &tokens,
    )
}

/// Whether comment-stripped `text` has a call that reads cookie `name`,
/// extracting local constant/default bindings directly from `text`.
/// Cookie names are compared case-sensitively.
#[must_use]
pub fn cookie_anchors(
    syntax: Syntax,
    text: &str,
    literals: &[LiteralSpan],
    name: &str,
    other: bool,
) -> bool {
    let bindings = ExtractedBindings::extract(syntax, text, literals).into_bindings();
    cookie_anchors_with(syntax, text, literals, name, other, &bindings)
}

/// Like [`cookie_anchors`], resolving constant and default-field cookie names
/// through `bindings` (issue #232). Cookie names are case-sensitive and kept
/// in a separate namespace from identifier words.
#[must_use]
pub fn cookie_anchors_with(
    syntax: Syntax,
    text: &str,
    literals: &[LiteralSpan],
    name: &str,
    other: bool,
    bindings: &[ConstBinding],
) -> bool {
    if other || name.is_empty() {
        return other;
    }
    let mut raw = read(syntax, text, literals);
    leave_out_other_requests(syntax, &mut raw);
    // Cookie names are case-sensitive per RFC 6265; keep literals separate from
    // exact-case identifier words so bindings never collide with cookie strings.
    let mut ids = Ids::new(false, false);
    let location = ParameterLocation::Cookie as u64;
    let table: Vec<Form> = forms(syntax, &raw, &mut ids)
        .into_iter()
        .filter(|form| form.location == location)
        .collect();
    let tokens: Vec<Token> = classify(syntax, &raw)
        .iter()
        .map(|lexeme| ids.token(lexeme))
        .collect();
    let encoded_bindings: Vec<(u64, BindingRhs)> = bindings
        .iter()
        .map(|binding| {
            let key = ids.word_id(&binding.name);
            let rhs = match &binding.rhs {
                ConstRhs::Lit(val) => BindingRhs::Lit(ids.literal_id(val)),
                ConstRhs::Alias(target) => BindingRhs::Alias(ids.word_id(target)),
            };
            (key, rhs)
        })
        .collect();
    param_key::key_anchors_with(
        &encoded_bindings,
        &table,
        location,
        ids.literal_id(name),
        other,
        &tokens,
    )
}
