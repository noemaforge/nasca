//! Tokens and lookup forms for [`crate::core::param_key`] (issue #162).
//!
//! Outside the formal model, which states what this module owes it (see
//! `formal/NascaProofs/ParamKey.lean`). Three passes:
//!
//! 1. [`scan`] reads the comment-stripped text into [`Raw`] tokens;
//! 2. [`write_out_destructuring`] turns `{ max: limit } = req.query` into
//!    `limit = req.query.max`, and [`write_out_blood`] does the like for the
//!    calls and attributes of Blood's `pkg/http`;
//! 3. [`classify`] finds the binders and the ends of statements.
//!
//! [`anchors`] then builds the forms of the language, including one for each
//! variable that holds a record of parameters, and asks the model.

use std::collections::{BTreeMap, BTreeSet};

use crate::core::fragment::ParameterLocation;
use crate::core::param_key::{
    self, BRACE, BRACKET, BindingRhs, Form, PAREN, Pattern, Shape, Token,
};
use crate::core::route_anchor::LiteralSpan;

/// The languages whose lookups are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    /// Rust.
    Rust,
    /// Go.
    Go,
    /// JavaScript and TypeScript.
    JavaScript,
    /// Python.
    Python,
    /// Java.
    Java,
    /// Kotlin and Scala.
    Kotlin,
    /// C#.
    Csharp,
    /// PHP.
    Php,
    /// Ruby.
    Ruby,
    /// Blood, with its `pkg/http`.
    Blood,
}

impl Syntax {
    /// Whether a line end can end a statement.
    const fn newline_ends(self) -> bool {
        matches!(
            self,
            Self::Go | Self::JavaScript | Self::Python | Self::Ruby | Self::Kotlin | Self::Blood
        )
    }

    /// Whether `a ? b : c` is a conditional.
    const fn has_conditional(self) -> bool {
        matches!(
            self,
            Self::JavaScript | Self::Java | Self::Csharp | Self::Php | Self::Ruby
        )
    }
}

/// A token before statements and binders are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Raw<'a> {
    Word(&'a str),
    Literal(&'a str),
    Scope,
    /// `=` or `:=`.
    Assign,
    Colon,
    /// The `?` of a conditional.
    Question,
    Opener(u64),
    Closer(u64),
    Comma,
    Semicolon,
    Newline,
    /// The arguments of a generic type.
    Generic(&'a str),
    Symbol,
    /// `@`, `!`, `~`, or an attribute's `[`, which can start a statement.
    Prefix,
}

/// Operators that are one symbol, longest first. `->` and `?->` are the scope
/// of PHP.
const OPERATORS: [&str; 35] = [
    "<<=", ">>=", "===", "!==", "<=>", "**=", "||=", "&&=", "??=", "//=", "...", "==", "!=", "<=",
    ">=", "=>", "=~", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", ".=", "->", "<-", "||", "&&",
    "??", "..", "?:", "!!", "@=",
];

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// How far a type or a pattern is read ahead, so that text full of openers
/// takes linear time.
const LOOKAHEAD: usize = 512;

/// The end of the generic arguments that open at `at`, if that is what `<` is.
fn generic_end(text: &str, at: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut groups = 0usize;
    let mut before = ' ';
    for (offset, c) in text[at..].char_indices().take(LOOKAHEAD) {
        let last = std::mem::replace(&mut before, c);
        match c {
            '{' | '(' => groups += 1,
            '}' | ')' => groups = groups.checked_sub(1)?,
            '&' if last == '&' => return None,
            // `Promise<{ a: string; f: () => void }>`
            ';' | '|' | '=' if groups > 0 => {}
            '>' if last == '=' => {}
            '|' => {}
            _ if c.is_whitespace() => {}
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(at + offset + 1);
                }
            }
            c if is_name(c) || ",.?&'[]:".contains(c) => {}
            _ => return None,
        }
    }
    None
}

fn scan<'a>(syntax: Syntax, text: &'a str, literals: &[LiteralSpan]) -> Vec<Raw<'a>> {
    let mut tokens = Vec::new();
    let mut literals = literals.iter().peekable();
    // For each open group, whether it is an attribute's bracket.
    let mut attributes = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if let Some(literal) = literals.next_if(|literal| literal.start <= at) {
            if literal.start == at && literal.end > at {
                tokens.push(Raw::Literal(
                    &text[literal.content_start..literal.content_end],
                ));
                at = literal.end;
            }
            continue;
        }
        let rest = &text[at..];
        let after = &rest[c.len_utf8()..];
        if is_name(c) || (c == '$' && after.starts_with(is_name)) {
            let mut end = at + c.len_utf8() + after.find(|c| !is_name(c)).unwrap_or(after.len());
            // `empty?` and `save!` are Ruby method names.
            if syntax == Syntax::Ruby
                && text[end..].starts_with(['?', '!'])
                && !text[end + 1..].starts_with('=')
            {
                end += 1;
            }
            let word = &text[at..end];
            // In r"max" the prefix belongs to the literal. Blood's b"max" is not
            // a `str`.
            let prefixes: &[&str] = match syntax {
                Syntax::Rust | Syntax::Python => &["r", "b", "u", "f", "br", "rb"],
                Syntax::Blood => &["r"],
                _ => &[],
            };
            if prefixes.contains(&word.to_ascii_lowercase().as_str())
                && literals.peek().is_some_and(|literal| literal.start == end)
            {
                at = end;
                continue;
            }
            // PHP's `$limit` is `limit`, but `$_GET` is a word of its own.
            let plain = word.strip_prefix('$').filter(|name| !name.starts_with('_'));
            tokens.push(Raw::Word(match syntax {
                Syntax::Php => plain.unwrap_or(word),
                _ => word,
            }));
            at = end;
            continue;
        }
        // A Ruby symbol names what it spells.
        if syntax == Syntax::Ruby
            && c == ':'
            && after.starts_with(is_name)
            && !text[..at].ends_with(|c| is_name(c) || c == ':')
        {
            let end = after.find(|c| !is_name(c)).unwrap_or(after.len());
            tokens.push(Raw::Literal(&after[..end]));
            at += 1 + end;
            continue;
        }
        if c == '<'
            && (text[..at].ends_with(is_name) || text[..at].ends_with("::"))
            && let Some(end) = generic_end(text, at)
        {
            tokens.push(Raw::Generic(&text[at + 1..end - 1]));
            at = end;
            continue;
        }
        let (token, len) = if rest.starts_with("?.[") || rest.starts_with("?.(") {
            (None, 2)
        } else if rest.starts_with("?->") {
            (Some(Raw::Scope), 3)
        } else if ["::", "?.", "&."].iter().any(|op| rest.starts_with(op))
            || (syntax == Syntax::Php && rest.starts_with("->"))
        {
            (Some(Raw::Scope), 2)
        } else if rest.starts_with(":=") {
            (Some(Raw::Assign), 2)
        } else if rest.starts_with("++") || rest.starts_with("--") {
            (None, 2)
        } else if let Some(operator) = OPERATORS.iter().find(|op| rest.starts_with(**op)) {
            (Some(Raw::Symbol), operator.len())
        } else {
            let token = match c {
                // PHP joins strings with a dot.
                '.' if syntax != Syntax::Php => Some(Raw::Scope),
                '=' => Some(Raw::Assign),
                ':' => Some(Raw::Colon),
                '?' => conditional(syntax, after).then_some(Raw::Question),
                '(' => Some(Raw::Opener(PAREN)),
                '[' if opens_attribute(syntax, &text[..at], &tokens) => {
                    attributes.push(true);
                    at += 1;
                    tokens.push(Raw::Prefix);
                    continue;
                }
                '[' => Some(Raw::Opener(BRACKET)),
                '{' => Some(Raw::Opener(BRACE)),
                ')' => Some(Raw::Closer(PAREN)),
                ']' => Some(Raw::Closer(BRACKET)),
                '}' => Some(Raw::Closer(BRACE)),
                // [FromQuery(Name = "max"), Range(1, 5)]
                ',' if attributes.last() == Some(&true) => Some(Raw::Symbol),
                ',' => Some(Raw::Comma),
                ';' => Some(Raw::Semicolon),
                '\n' => (tokens.last() != Some(&Raw::Newline)).then_some(Raw::Newline),
                // A backslash at the end of a line continues it.
                '\\' if after
                    .trim_start_matches([' ', '\t', '\r'])
                    .starts_with('\n') =>
                {
                    at += 1 + after.find('\n').map_or(0, |newline| newline + 1);
                    continue;
                }
                // Kotlin's and TypeScript's `name!`.
                '!' if text[..at].ends_with(is_name) => None,
                '@' | '!' | '~' => Some(Raw::Prefix),
                // #region
                '#' if syntax == Syntax::Csharp => Some(Raw::Prefix),
                c if c.is_whitespace() => None,
                _ => Some(Raw::Symbol),
            };
            (token, c.len_utf8())
        };
        match token {
            Some(Raw::Opener(_)) => attributes.push(false),
            Some(Raw::Closer(_)) if attributes.pop() == Some(true) => {
                tokens.push(Raw::Symbol);
                at += len;
                continue;
            }
            _ => {}
        }
        tokens.extend(token);
        at += len;
    }
    tokens
}

/// Whether `?` starts a conditional: not `limit?: T`, `Int?` or `List<?>`.
fn conditional(syntax: Syntax, after: &str) -> bool {
    syntax.has_conditional()
        && after
            .trim_start()
            .starts_with(|c| !matches!(c, ':' | '>' | ',' | ')' | '=' | ';' | ']'))
}

/// Whether `[` opens an attribute: `#[...]`, or C#'s `[...]` where no value or
/// type can stand before it.
fn opens_attribute(syntax: Syntax, before: &str, tokens: &[Raw<'_>]) -> bool {
    match syntax {
        Syntax::Php | Syntax::Rust => before.ends_with('#') || before.ends_with("#!"),
        Syntax::Csharp => {
            matches!(
                tokens.iter().rev().find(|token| **token != Raw::Newline),
                None | Some(
                    Raw::Opener(PAREN | BRACE)
                        | Raw::Closer(BRACE)
                        | Raw::Comma
                        | Raw::Semicolon
                        | Raw::Symbol
                        | Raw::Prefix
                )
            )
        }
        _ => false,
    }
}

/// A place where parameters of one location can be read by key.
struct Record {
    /// Its tokens, as words, `.`, `()` and `_` for any one word.
    opening: &'static str,
    locations: &'static [ParameterLocation],
}

const QUERY: &[ParameterLocation] = &[ParameterLocation::Query];
const PATH: &[ParameterLocation] = &[ParameterLocation::Path];
const HEADER: &[ParameterLocation] = &[ParameterLocation::Header];
const COOKIE: &[ParameterLocation] = &[ParameterLocation::Cookie];
const QUERY_OR_PATH: &[ParameterLocation] = &[ParameterLocation::Query, ParameterLocation::Path];

const fn record(opening: &'static str, locations: &'static [ParameterLocation]) -> Record {
    Record { opening, locations }
}

/// The records that the request offers, read by member, index or [`getters`].
fn records(syntax: Syntax) -> &'static [Record] {
    match syntax {
        Syntax::Go => {
            const {
                &[
                    record("URL . Query ( )", QUERY),
                    record("Vars ( _ )", PATH),
                    record("r . Header", HEADER),
                    record("req . Header", HEADER),
                    record("request . Header", HEADER),
                ]
            }
        }
        Syntax::JavaScript => {
            const {
                &[
                    record("req . query", QUERY),
                    record("request . query", QUERY),
                    record("ctx . query", QUERY),
                    record("searchParams", QUERY),
                    record("req . params", PATH),
                    record("request . params", PATH),
                    record("ctx . params", PATH),
                    record("req . headers", HEADER),
                    record("request . headers", HEADER),
                    record("ctx . headers", HEADER),
                    record("req . cookies", COOKIE),
                    record("request . cookies", COOKIE),
                ]
            }
        }
        Syntax::Python => {
            const {
                &[
                    record("request . args", QUERY),
                    record("request . query_params", QUERY),
                    record("request . GET", QUERY),
                    record("request . view_args", PATH),
                    record("request . path_params", PATH),
                    record("request . headers", HEADER),
                    record("request . cookies", COOKIE),
                    record("request . COOKIES", COOKIE),
                ]
            }
        }
        Syntax::Rust => {
            const {
                &[
                    record("req . headers ( )", HEADER),
                    record("request . headers ( )", HEADER),
                    record("req . match_info ( )", PATH),
                ]
            }
        }
        Syntax::Kotlin => {
            const {
                &[
                    record("request . queryParameters", QUERY),
                    record("call . queryParameters", QUERY),
                    record("call . parameters", QUERY_OR_PATH),
                    record("request . headers", HEADER),
                    record("request . cookies", COOKIE),
                ]
            }
        }
        Syntax::Csharp => {
            const {
                &[
                    record("Request . Query", QUERY),
                    record("Request . RouteValues", PATH),
                    record("Request . Headers", HEADER),
                    record("Request . Cookies", COOKIE),
                ]
            }
        }
        Syntax::Php => {
            const {
                &[
                    record("$_GET", QUERY),
                    record("$_COOKIE", COOKIE),
                    record("request . query", QUERY),
                    record("request . headers", HEADER),
                    record("request . cookies", COOKIE),
                ]
            }
        }
        Syntax::Ruby => {
            const {
                &[
                    record("params", QUERY_OR_PATH),
                    record("request . headers", HEADER),
                    record("cookies", COOKIE),
                ]
            }
        }
        Syntax::Java | Syntax::Blood => &[],
    }
}

/// The methods that read one key of a record.
const fn getters(syntax: Syntax) -> &'static [&'static str] {
    match syntax {
        Syntax::Go => &["Get"],
        Syntax::JavaScript | Syntax::Kotlin => &["get"],
        Syntax::Php => &["get", "getInt", "getString", "getBoolean"],
        Syntax::Python => &["get", "getlist"],
        Syntax::Rust => &["get", "query"],
        Syntax::Ruby => &["fetch", "require"],
        Syntax::Csharp => &["TryGetValue"],
        Syntax::Java | Syntax::Blood => &[],
    }
}

/// Calls that read a key in their first argument, or after `_ ,`.
fn calls(syntax: Syntax) -> &'static [Record] {
    match syntax {
        Syntax::Go => {
            const {
                &[
                    record(". PathValue (", PATH),
                    record(". FormValue (", QUERY),
                    record("URLParam ( _ ,", PATH),
                    record(". URLParam (", PATH),
                    // Gin, Echo, Fiber.
                    record(". Query (", QUERY),
                    record(". DefaultQuery (", QUERY),
                    record(". GetQuery (", QUERY),
                    record(". QueryParam (", QUERY),
                    record(". Param (", PATH),
                    record(". Params (", PATH),
                    record(". GetHeader (", HEADER),
                    record(". Header . Get (", HEADER),
                ]
            }
        }
        Syntax::JavaScript => {
            const {
                &[
                    record("req . get (", HEADER),
                    record("req . header (", HEADER),
                    record("request . header (", HEADER),
                    // Hono.
                    record("req . query (", QUERY),
                    record("req . param (", PATH),
                ]
            }
        }
        Syntax::Java | Syntax::Kotlin => {
            const {
                &[
                    record(". getParameter (", QUERY),
                    record(". getHeader (", HEADER),
                    record(". getQueryString (", QUERY),
                    record(". queryParam (", QUERY),
                    record(". pathVariable (", PATH),
                    record(". pathParam (", PATH),
                ]
            }
        }
        Syntax::Php => {
            const {
                &[
                    // Laravel.
                    record("request . get (", QUERY),
                    record("request ( ) . query (", QUERY),
                    record("request ( ) . input (", QUERY),
                    record("request ( ) . route (", PATH),
                    record("request ( ) . header (", HEADER),
                    record("request . query (", QUERY),
                    record("request . input (", QUERY),
                    record("request . route (", PATH),
                    record("request . header (", HEADER),
                    record("request . cookie (", COOKIE),
                ]
            }
        }
        Syntax::Blood => {
            const {
                &[
                    record("req . header (", HEADER),
                    record("request . header (", HEADER),
                ]
            }
        }
        _ => &[],
    }
}

/// A function of Blood's `pkg/http` that reads a key from the request.
struct BloodReader {
    /// Its path after `http`, up to the arguments.
    path: &'static str,
    /// How many arguments stand before the key.
    before: usize,
    locations: &'static [ParameterLocation],
}

const fn reader(
    path: &'static str,
    before: usize,
    locations: &'static [ParameterLocation],
) -> BloodReader {
    BloodReader {
        path,
        before,
        locations,
    }
}

/// `query_param` of `std.url` and `http.Form` are left out: they also read a
/// form's body or the URL of another service.
const BLOOD_READERS: &[BloodReader] = &[
    // app/app.blood: the methods, called as functions.
    reader(". Request . header (", 1, HEADER),
    reader(". At . header (", 1, HEADER),
    // app/middleware.blood and http.blood.
    reader(". request_header (", 2, HEADER),
    reader(". api_key_header (", 2, HEADER),
    reader(". header (", 2, HEADER),
    // app/routes.blood.
    reader(". header_str (", 2, HEADER),
    reader(". header_str_opt (", 2, HEADER),
    reader(". cookie_str (", 2, COOKIE),
    reader(". cookie_str_opt (", 2, COOKIE),
    reader(". query_str (", 1, QUERY),
    reader(". query_str_opt (", 1, QUERY),
    reader(". query_u64 (", 1, QUERY),
    reader(". path_str (", 1, PATH),
    reader(". path_u64 (", 1, PATH),
    // form.blood: from the value of the `Cookie` header.
    reader(". Cookie . get (", 1, COOKIE),
];

/// The attributes of an operation in app/api.blood that bind its parameters:
/// `@http.headers(tenant: "X-Tenant", accept)`.
const BLOOD_BINDINGS: &[Record] = &[
    record("http . headers (", HEADER),
    record("http . cookies (", COOKIE),
    record("http . query_params (", QUERY),
];

/// The attributes of one parameter (app/route.blood) or field
/// (app/derive_query.blood), each with the label of the key.
const BLOOD_ANNOTATIONS: &[(Record, &str)] = &[
    (record("http . Route (", QUERY), "query"),
    (record("http . Route (", HEADER), "header"),
    (record("http . Route (", COOKIE), "cookie"),
    (record("http . Query (", QUERY), "name"),
];

/// Stands for `http` where [`write_out_blood`] has put the key first. No source
/// has this word.
const WRITTEN_OUT: &str = "@http";

/// Annotations that name the parameter declared after them, or, in Python, the
/// call whose `alias` does. The labels are those of the name.
fn annotations(syntax: Syntax) -> (&'static [Record], &'static [&'static str]) {
    match syntax {
        Syntax::Java | Syntax::Kotlin => (
            const {
                &[
                    record("RequestParam", QUERY),
                    record("QueryParam", QUERY),
                    record("PathVariable", PATH),
                    record("PathParam", PATH),
                    record("RequestHeader", HEADER),
                    record("HeaderParam", HEADER),
                    record("CookieValue", COOKIE),
                    record("CookieParam", COOKIE),
                ]
            },
            &["value", "name"],
        ),
        Syntax::JavaScript => (
            const {
                &[
                    record("Query", QUERY),
                    record("Param", PATH),
                    record("Headers", HEADER),
                ]
            },
            &[],
        ),
        Syntax::Csharp => (
            const {
                &[
                    record("FromQuery", QUERY),
                    record("FromRoute", PATH),
                    record("FromHeader", HEADER),
                ]
            },
            &["Name"],
        ),
        Syntax::Php => (const { &[record("MapQueryParameter", QUERY)] }, &["name"]),
        Syntax::Python => (
            const {
                &[
                    record("Query", QUERY),
                    record("Path", PATH),
                    record("Header", HEADER),
                    record("Cookie", COOKIE),
                ]
            },
            &["alias"],
        ),
        Syntax::Rust | Syntax::Go | Syntax::Ruby | Syntax::Blood => (&[], &[]),
    }
}

/// Whether `tokens` start with a record's opening; its length.
fn opens(opening: &str, tokens: &[Raw<'_>]) -> Option<usize> {
    let mut len = 0;
    for expected in opening.split(' ') {
        let matched = match (expected, tokens.get(len)?) {
            ("_", Raw::Word(_))
            | (".", Raw::Scope)
            | ("(", Raw::Opener(PAREN))
            | (")", Raw::Closer(PAREN))
            | (",", Raw::Comma) => true,
            (expected, Raw::Word(word)) => expected == *word,
            _ => false,
        };
        if !matched {
            return None;
        }
        len += 1;
    }
    Some(len)
}

/// Whether a value ends here, apart from a cast or an empty default, as in
/// `req.query as Q` and `req.query || {}`.
fn value_ends(rest: &[Raw<'_>]) -> bool {
    matches!(
        rest,
        [] | [
            Raw::Semicolon | Raw::Newline | Raw::Comma | Raw::Closer(_) | Raw::Word("as"),
            ..
        ] | [Raw::Symbol, Raw::Opener(BRACE), Raw::Closer(BRACE), ..]
    )
}

/// The record that is the whole value at the start of `tokens`, and its length.
/// Words may stand before it, as in `r.URL.Query()` or `this.req.query`.
fn whole_record(syntax: Syntax, tokens: &[Raw<'_>]) -> Option<(&'static Record, usize)> {
    let mut start = 0;
    loop {
        if let Some(found) = records(syntax).iter().find_map(|record| {
            let len = opens(record.opening, &tokens[start..])?;
            value_ends(&tokens[start + len..]).then_some((record, start + len))
        }) {
            return Some(found);
        }
        match tokens.get(start..start + 2)? {
            [Raw::Word(_), Raw::Scope] => start += 2,
            _ => return None,
        }
    }
}

/// `{ max: limit, page = 1 } = req.query` as `limit = req.query.max;
/// page = req.query.page;`. Only a pattern without nesting whose value is
/// exactly a record is written out.
fn write_out_destructuring<'a>(syntax: Syntax, tokens: Vec<Raw<'a>>) -> Vec<Raw<'a>> {
    if syntax != Syntax::JavaScript {
        return tokens;
    }
    let mut out = Vec::with_capacity(tokens.len());
    let mut at = 0;
    while at < tokens.len() {
        if tokens[at] == Raw::Opener(BRACE)
            && let Some((written, len)) = written_out(syntax, &tokens[at..])
        {
            out.extend(written);
            at += len;
        } else {
            out.push(tokens[at]);
            at += 1;
        }
    }
    out
}

/// The place of the next token that is not a line end.
fn skip_newlines(tokens: &[Raw<'_>], mut at: usize) -> usize {
    while tokens.get(at) == Some(&Raw::Newline) {
        at += 1;
    }
    at
}

/// Where argument number `index` starts in the group that opens before `start`,
/// if there is one near.
fn argument(tokens: &[Raw<'_>], start: usize, index: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut commas = 0;
    let mut at = start;
    while commas < index {
        match tokens.get(at).filter(|_| at < start + LOOKAHEAD)? {
            Raw::Opener(_) => depth += 1,
            Raw::Closer(_) => depth = depth.checked_sub(1)?,
            Raw::Comma if depth == 0 => commas += 1,
            _ => {}
        }
        at += 1;
    }
    Some(skip_newlines(tokens, at))
}

/// Rewrites what Blood spells in a way that no form has:
///
/// - `http.query_str(hit, "max")` has its key first;
/// - `@http.headers(limit: "max", q)` is `limit = http.headers("max");
///   q = http.headers("q");`;
/// - `req.header("max", value)`, which sets a header, has no key;
/// - the line end between `@http.Query(...)` and its field is left out.
fn write_out_blood(mut tokens: Vec<Raw<'_>>) -> Vec<Raw<'_>> {
    for at in 0..tokens.len() {
        if let [Raw::Scope, Raw::Word("header"), Raw::Opener(PAREN), ..] = tokens[at..]
            && let Some(value) = argument(&tokens, at + 3, 1)
            && !matches!(tokens.get(value), Some(Raw::Closer(_)))
        {
            let key = skip_newlines(&tokens, at + 3);
            if matches!(tokens[key], Raw::Literal(_)) {
                tokens[key] = Raw::Symbol;
            }
        }
    }
    // From the last to the first, so that a call in an argument comes first.
    for at in (0..tokens.len()).rev() {
        if tokens[at] == Raw::Word("http") && (at == 0 || tokens[at - 1] != Raw::Scope) {
            put_key_first(&mut tokens, at);
        }
    }
    let mut out = Vec::with_capacity(tokens.len());
    let mut at = 0;
    while at < tokens.len() {
        if tokens[at] == Raw::Prefix {
            if let Some((written, len)) = binding_written_out(&tokens[at + 1..]) {
                out.extend(written);
                at += 1 + len;
                continue;
            }
            if let Some(close) = annotation_end(&tokens[at + 1..]) {
                let close = at + 1 + close;
                out.extend(&tokens[at..=close]);
                at = skip_newlines(&tokens, close + 1);
                continue;
            }
        }
        out.push(tokens[at]);
        at += 1;
    }
    out
}

/// Puts the key of the reader that is called at `at` before its other
/// arguments.
fn put_key_first(tokens: &mut [Raw<'_>], at: usize) {
    let Some((reader, len)) = BLOOD_READERS
        .iter()
        .find_map(|reader| Some((reader, opens(reader.path, &tokens[at + 1..])?)))
    else {
        return;
    };
    let start = at + 1 + len;
    let Some(key) = argument(tokens, start, reader.before) else {
        return;
    };
    // The key is the last argument.
    let mut end = skip_newlines(tokens, key + 1);
    if tokens.get(end) == Some(&Raw::Comma) {
        end = skip_newlines(tokens, end + 1);
    }
    if !matches!(tokens.get(key), Some(Raw::Literal(_)))
        || tokens.get(end) != Some(&Raw::Closer(PAREN))
    {
        return;
    }
    // `a, b, "max"` becomes `"max" a, b,` and then `"max", a, b`.
    let arguments = &mut tokens[start..=key];
    arguments.rotate_right(1);
    if let Some(comma) = arguments.iter().rposition(|token| *token == Raw::Comma) {
        arguments[1..=comma].rotate_right(1);
    }
    tokens[at] = Raw::Word(WRITTEN_OUT);
}

/// The bindings of an attribute, one statement for each, and its length.
fn binding_written_out<'a>(tokens: &[Raw<'a>]) -> Option<(Vec<Raw<'a>>, usize)> {
    let len = BLOOD_BINDINGS
        .iter()
        .find_map(|binding| opens(binding.opening, tokens))?;
    let name = tokens[len - 2];
    let mut written = Vec::new();
    let mut at = skip_newlines(tokens, len);
    loop {
        let &Raw::Word(label) = tokens.get(at)? else {
            return None;
        };
        at = skip_newlines(tokens, at + 1);
        let mut key = label;
        if tokens.get(at) == Some(&Raw::Colon) {
            at = skip_newlines(tokens, at + 1);
            let &Raw::Literal(text) = tokens.get(at)? else {
                return None;
            };
            // An empty name stands for the parameter's own.
            if !text.is_empty() {
                key = text;
            }
            at = skip_newlines(tokens, at + 1);
        }
        written.extend([
            Raw::Word(label),
            Raw::Assign,
            Raw::Word(WRITTEN_OUT),
            Raw::Scope,
            name,
            Raw::Opener(PAREN),
            Raw::Literal(key),
            Raw::Closer(PAREN),
            Raw::Semicolon,
        ]);
        if tokens.get(at) == Some(&Raw::Comma) {
            at = skip_newlines(tokens, at + 1);
        } else if tokens.get(at) != Some(&Raw::Closer(PAREN)) {
            return None;
        }
        if tokens.get(at) == Some(&Raw::Closer(PAREN)) {
            return Some((written, at + 1));
        }
    }
}

/// Where the attribute of one parameter or field closes.
fn annotation_end(tokens: &[Raw<'_>]) -> Option<usize> {
    let len = BLOOD_ANNOTATIONS
        .iter()
        .find_map(|(annotation, _)| opens(annotation.opening, tokens))?;
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate().skip(len).take(LOOKAHEAD) {
        match token {
            Raw::Opener(_) => depth += 1,
            Raw::Closer(_) if depth == 0 => return Some(at),
            Raw::Closer(_) => depth -= 1,
            _ => {}
        }
    }
    None
}

/// The tokens of `text`, with the spellings that no form has written out.
fn read<'a>(syntax: Syntax, text: &'a str, literals: &[LiteralSpan]) -> Vec<Raw<'a>> {
    let tokens = scan(syntax, text, literals);
    match syntax {
        Syntax::Blood => write_out_blood(tokens),
        _ => write_out_destructuring(syntax, tokens),
    }
}

fn written_out<'a>(syntax: Syntax, tokens: &[Raw<'a>]) -> Option<(Vec<Raw<'a>>, usize)> {
    let mut depth = 0usize;
    let close = tokens.iter().take(LOOKAHEAD).position(|token| {
        match token {
            Raw::Opener(_) => depth += 1,
            Raw::Closer(_) => depth -= 1,
            _ => {}
        }
        depth == 0
    })?;
    if tokens.get(close + 1) != Some(&Raw::Assign) {
        return None;
    }
    let value = &tokens[close + 2..];
    let (_, len) = whole_record(syntax, value)?;
    let mut written = Vec::new();
    let mut entry = Vec::new();
    for token in tokens[1..close].iter().chain([&Raw::Comma]) {
        match token {
            Raw::Opener(_) => depth += 1,
            Raw::Closer(_) => depth -= 1,
            Raw::Comma if depth == 0 => {
                if let Some((key, name)) = entry_names(&entry)? {
                    written.extend([Raw::Word(name), Raw::Assign]);
                    written.extend(&value[..len]);
                    match key {
                        Raw::Word(_) => written.extend([Raw::Scope, key]),
                        _ => written.extend([Raw::Opener(BRACKET), key, Raw::Closer(BRACKET)]),
                    }
                    written.push(Raw::Semicolon);
                }
                entry.clear();
                continue;
            }
            Raw::Newline => continue,
            _ => {}
        }
        entry.push(*token);
    }
    Some((written, close + 2 + len))
}

/// The key and the variable of one entry of a pattern: none for the rest or for
/// nothing, and no answer at all for a nested pattern.
#[allow(clippy::option_option)]
fn entry_names<'a>(entry: &[Raw<'a>]) -> Option<Option<(Raw<'a>, &'a str)>> {
    match entry {
        [] | [Raw::Symbol, Raw::Word(_)] => Some(None),
        [Raw::Word(name)] | [Raw::Word(name), Raw::Assign, ..] => {
            Some(Some((Raw::Word(name), name)))
        }
        [
            key @ (Raw::Word(_) | Raw::Literal(_)),
            Raw::Colon,
            Raw::Word(name),
        ]
        | [
            key @ (Raw::Word(_) | Raw::Literal(_)),
            Raw::Colon,
            Raw::Word(name),
            Raw::Assign,
            ..,
        ] => Some(Some((*key, name))),
        _ => None,
    }
}

/// A classified token, with texts instead of ids.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Lexeme<'a> {
    Word(&'a str),
    Literal(&'a str),
    Scope,
    Binder(Vec<&'a str>),
    Opener(u64),
    Closer,
    Comma,
    Stop,
    Symbol,
}

/// What is known of the statement being read in one open group.
#[derive(Debug, Default)]
struct Statement<'a> {
    /// The group's opener.
    opener: Option<u64>,
    /// Conditionals that still need their `:`.
    conditionals: usize,
    /// Python lambdas that still need their `:`.
    lambdas: usize,
    /// The first word.
    first: Option<&'a str>,
    /// The names before the `:` of a declaration, which its `=` gives too.
    typed: Option<Vec<&'a str>>,
    /// In the head of an `if`, `while`, `for` or `switch`: whether it has a
    /// binder.
    head: Option<bool>,
    /// Whether the statement has had such a head.
    had_head: bool,
    /// Whether this is the group of Go's `var (`, whose lines are statements
    /// that declare.
    declares: bool,
    /// Where the current value or declaration starts in the output.
    start: usize,
}

impl<'a> Statement<'a> {
    fn new(opener: Option<u64>, start: usize) -> Self {
        Self {
            opener,
            start,
            ..Self::default()
        }
    }

    /// The next statement of this group.
    fn next(&self, start: usize) -> Self {
        Self {
            declares: self.declares,
            ..Self::new(self.opener, start)
        }
    }

    /// Whether statements stand in this group.
    fn holds_statements(&self) -> bool {
        self.declares || matches!(self.opener, None | Some(BRACE))
    }
}

const HEADS: [&str; 6] = ["if", "while", "for", "switch", "elsif", "unless"];

/// Words that open a Python block.
const PYTHON_BLOCKS: [&str; 15] = [
    "if", "elif", "else", "for", "while", "with", "def", "class", "try", "except", "finally",
    "match", "case", "async", "lambda",
];

fn classify<'a>(syntax: Syntax, tokens: &[Raw<'a>]) -> Vec<Lexeme<'a>> {
    let mut out: Vec<Lexeme<'a>> = Vec::with_capacity(tokens.len());
    let mut groups = vec![Statement::new(None, 0)];
    for (at, token) in tokens.iter().enumerate() {
        let len = out.len();
        let Some(group) = groups.last_mut() else {
            break;
        };
        match *token {
            Raw::Word(word) => {
                // Rust's `if a { ... } let b` has no other end of a statement.
                if word == "let" && out.last() == Some(&Lexeme::Closer) {
                    group.first = None;
                    group.had_head = false;
                }
                group.first.get_or_insert(word);
                if HEADS.contains(&word) {
                    group.head = Some(false);
                    group.had_head = true;
                }
                if syntax == Syntax::Python && word == "lambda" {
                    group.lambdas += 1;
                }
                out.push(Lexeme::Word(word));
            }
            Raw::Literal(text) => out.push(Lexeme::Literal(text)),
            Raw::Scope => out.push(Lexeme::Scope),
            Raw::Generic(_) => {}
            Raw::Symbol | Raw::Prefix => out.push(Lexeme::Symbol),
            Raw::Question => {
                group.conditionals += 1;
                out.push(Lexeme::Symbol);
            }
            Raw::Colon => {
                let case = matches!(group.first, Some("case" | "default"));
                if group.conditionals > 0 {
                    group.conditionals -= 1;
                    out.push(Lexeme::Symbol);
                } else if group.lambdas > 0 {
                    group.lambdas -= 1;
                    out.push(Lexeme::Stop);
                } else if case && group.holds_statements()
                    || syntax == Syntax::Python
                        && group.opener.is_none()
                        && group
                            .first
                            .is_some_and(|first| PYTHON_BLOCKS.contains(&first))
                {
                    out.push(Lexeme::Stop);
                    *group = group.next(len + 1);
                } else {
                    let names = match out.last() {
                        Some(Lexeme::Word(name)) => vec![*name],
                        _ => Vec::new(),
                    };
                    group.typed = Some(names.clone());
                    out.push(Lexeme::Binder(names));
                }
            }
            Raw::Assign => {
                let names = group
                    .typed
                    .take()
                    .filter(|names| !names.is_empty())
                    .unwrap_or_else(|| targets(syntax, group, &out));
                if let Some(bound) = &mut group.head {
                    *bound = true;
                }
                out.push(Lexeme::Binder(names));
            }
            Raw::Opener(id) => {
                // let Some(limit) = f() else { ... }
                let otherwise = matches!(syntax, Syntax::Rust | Syntax::Blood)
                    && group.first == Some("let")
                    && !group.had_head
                    && out.last() == Some(&Lexeme::Word("else"));
                if id == BRACE && (group.head.take() == Some(true) || otherwise) {
                    out.push(Lexeme::Stop);
                }
                let declares = syntax == Syntax::Go
                    && id == PAREN
                    && matches!(out.last(), Some(Lexeme::Word("var" | "const")));
                out.push(Lexeme::Opener(id));
                let mut inner = Statement::new(Some(id), out.len());
                inner.declares = declares;
                groups.push(inner);
            }
            Raw::Closer(id) => {
                if groups.len() > 1 {
                    groups.pop();
                }
                out.push(Lexeme::Closer);
                // public int PageSize { get; set; } has no other end.
                let next = tokens[at + 1..].iter().find(|next| **next != Raw::Newline);
                if matches!(syntax, Syntax::Csharp | Syntax::Java)
                    && id == BRACE
                    && matches!(next, Some(Raw::Word(_) | Raw::Prefix))
                    && let Some(group) = groups.last_mut()
                    && group.holds_statements()
                {
                    out.push(Lexeme::Stop);
                    *group = group.next(out.len());
                }
            }
            Raw::Comma => {
                let holds = group.holds_statements();
                out.push(Lexeme::Comma);
                group.typed = None;
                if !holds {
                    *group = group.next(len + 1);
                }
            }
            Raw::Semicolon => {
                out.push(Lexeme::Stop);
                // Go's `if v := f(); v != ""` is still in the head.
                let head = group.head;
                *group = group.next(len + 1);
                group.head = head;
            }
            // Outside brackets no line of Python ends in a comma, so the span
            // starts inside a list.
            Raw::Newline
                if syntax == Syntax::Python
                    && group.opener.is_none()
                    && out.last() == Some(&Lexeme::Comma) =>
            {
                *group = group.next(len);
            }
            Raw::Newline => {
                let counts = if syntax == Syntax::Python {
                    group.opener.is_none()
                } else {
                    group.holds_statements()
                };
                // A multiline Blood struct literal without a trailing comma
                // (`Header {\n  name: "X",\n  value: "1"\n}`) must not emit
                // `Stop` before `}`, or `argumentEnds` / `hasFieldValue` fail.
                let next = tokens[at + 1..]
                    .iter()
                    .find(|token| **token != Raw::Newline);
                let before_brace_close =
                    syntax == Syntax::Blood && next == Some(&Raw::Closer(BRACE));
                if syntax.newline_ends()
                    && counts
                    && !before_brace_close
                    && !continues(syntax, &out, &tokens[at + 1..])
                {
                    out.push(Lexeme::Stop);
                    *group = group.next(len + 1);
                }
            }
        }
    }
    out
}

/// Whether a statement goes on after a line end.
fn continues(syntax: Syntax, before: &[Lexeme<'_>], after: &[Raw<'_>]) -> bool {
    let open = matches!(
        before.last(),
        None | Some(
            Lexeme::Scope
                | Lexeme::Binder(_)
                | Lexeme::Opener(_)
                | Lexeme::Comma
                | Lexeme::Stop
                | Lexeme::Symbol
        )
    );
    let next = after.iter().find(|token| **token != Raw::Newline);
    open || match syntax {
        // An operator at the start of a line is a unary one in these.
        Syntax::Python | Syntax::Go => false,
        Syntax::Ruby => next == Some(&Raw::Scope),
        _ => matches!(
            next,
            Some(Raw::Scope | Raw::Question | Raw::Colon | Raw::Symbol)
        ),
    }
}

/// The names that an `=` or `:=` after `out` gives.
fn targets<'a>(syntax: Syntax, group: &Statement<'a>, out: &[Lexeme<'a>]) -> Vec<&'a str> {
    let declaration = &out[group.start.min(out.len())..];
    // var limit, err string = f()
    if syntax == Syntax::Go
        && let Some(mut rest) = match declaration {
            [Lexeme::Word("var" | "const"), rest @ ..] => Some(rest),
            rest => group.declares.then_some(rest),
        }
    {
        let mut names = Vec::new();
        while let [Lexeme::Word(name), after @ ..] = rest {
            names.push(*name);
            match after {
                [Lexeme::Comma, after @ ..] => rest = after,
                _ => break,
            }
        }
        return names;
    }
    match declaration {
        // Some(limit) = f(), Ok(mut limit) = f()
        [before @ .., Lexeme::Closer] if matches!(syntax, Syntax::Rust | Syntax::Blood) => {
            let words = before
                .iter()
                .rev()
                .take_while(|token| matches!(token, Lexeme::Word(_)))
                .count();
            match before.split_at(before.len() - words) {
                ([.., Lexeme::Word(_), Lexeme::Opener(PAREN)], [.., Lexeme::Word(name)]) => {
                    vec![*name]
                }
                _ => Vec::new(),
            }
        }
        [.., Lexeme::Word(last)] => {
            let mut names = vec![*last];
            let lists = matches!(syntax, Syntax::Go | Syntax::Python | Syntax::Ruby);
            if lists && group.holds_statements() {
                let mut rest = &declaration[..declaration.len() - 1];
                while let [before @ .., Lexeme::Word(name), Lexeme::Comma] = rest {
                    names.insert(0, name);
                    rest = before;
                }
                // `f(x), y = ...` and `x.a, y = ...` keep only plain names.
            }
            names
        }
        _ => Vec::new(),
    }
}

/// Ids for texts. Header names that differ in case are equal when `fold` is
/// true. When `fold_words` is false (header setter/reader checks with constant
/// bindings), literal texts are folded and placed in a separate namespace from
/// exact-case identifier words so `g.passcodeHeader` and `cfg.PasscodeHeader`
/// never collapse into a self-cycle.
struct Ids {
    ids: BTreeMap<String, u64>,
    fold: bool,
    fold_words: bool,
}

impl Ids {
    fn new(fold: bool, fold_words: bool) -> Self {
        Self {
            ids: BTreeMap::new(),
            fold,
            fold_words,
        }
    }

    fn intern(&mut self, key: String) -> u64 {
        let next = self.ids.len() as u64;
        *self.ids.entry(key).or_insert(next)
    }

    fn id(&mut self, text: &str) -> u64 {
        if self.fold_words {
            let text = if self.fold {
                text.to_ascii_lowercase()
            } else {
                text.to_owned()
            };
            self.intern(text)
        } else {
            self.literal_id(text)
        }
    }

    fn literal_id(&mut self, text: &str) -> u64 {
        let text = if self.fold {
            text.to_ascii_lowercase()
        } else {
            text.to_owned()
        };
        if self.fold_words {
            self.intern(text)
        } else {
            self.intern(format!("l:{text}"))
        }
    }

    fn word_id(&mut self, text: &str) -> u64 {
        if self.fold_words {
            self.id(text)
        } else {
            self.intern(format!("w:{text}"))
        }
    }

    fn token(&mut self, lexeme: &Lexeme<'_>) -> Token {
        match lexeme {
            Lexeme::Word(text) => Token::Word(self.word_id(text)),
            Lexeme::Literal(text) => Token::Literal {
                text: self.literal_id(text),
                stem: text
                    .strip_suffix('=')
                    .filter(|stem| !stem.is_empty())
                    .map(|stem| self.literal_id(stem)),
            },
            Lexeme::Scope => Token::Scope,
            Lexeme::Binder(names) => {
                Token::Binder(names.iter().map(|name| self.word_id(name)).collect())
            }
            Lexeme::Opener(id) => Token::Opener(*id),
            Lexeme::Closer => Token::Closer,
            Lexeme::Comma => Token::Comma,
            Lexeme::Stop => Token::Stop,
            Lexeme::Symbol => Token::Symbol,
        }
    }

    fn opening(&mut self, opening: &str) -> Vec<Pattern> {
        opening
            .split(' ')
            .map(|part| {
                Pattern::Token(match part {
                    "_" => return Pattern::AnyWord,
                    "." => Token::Scope,
                    "(" => Token::Opener(PAREN),
                    ")" => Token::Closer,
                    "{" => Token::Opener(BRACE),
                    "," => Token::Comma,
                    "@" => Token::Symbol,
                    word => Token::Word(self.word_id(word)),
                })
            })
            .collect()
    }
}

/// Variables that hold a record, with its locations.
fn record_variables<'a>(
    syntax: Syntax,
    tokens: &[Raw<'a>],
) -> Vec<(&'a str, &'static [ParameterLocation])> {
    let mut found = Vec::new();
    for at in 0..tokens.len() {
        match &tokens[at..] {
            [Raw::Word(name), Raw::Assign, value @ ..] => {
                if let Some((record, _)) = whole_record(syntax, value) {
                    found.push((*name, record.locations));
                }
            }
            // Query(params): Query<HashMap<String, String>>
            [
                Raw::Word(extractor),
                Raw::Opener(PAREN),
                Raw::Word(name),
                Raw::Closer(PAREN),
                Raw::Colon,
                rest @ ..,
            ] if syntax == Syntax::Rust => {
                let map = rest.iter().take(8).find_map(|token| match token {
                    Raw::Generic(inner) => {
                        Some(inner.contains("HashMap<") || inner.contains("BTreeMap<"))
                    }
                    _ => None,
                });
                match *extractor {
                    "Query" if map == Some(true) => found.push((*name, QUERY)),
                    "Path" if map == Some(true) => found.push((*name, PATH)),
                    _ => {}
                }
            }
            // headers: HeaderMap
            [Raw::Word(name), Raw::Colon, rest @ ..] if syntax == Syntax::Rust => {
                let map = rest
                    .iter()
                    .take_while(|token| matches!(token, Raw::Word(_) | Raw::Scope | Raw::Symbol))
                    .any(|token| *token == Raw::Word("HeaderMap"));
                if map {
                    found.push((*name, HEADER));
                }
            }
            _ => {}
        }
    }
    found
}

fn forms(syntax: Syntax, tokens: &[Raw<'_>], ids: &mut Ids) -> Vec<Form> {
    let mut forms = Vec::new();
    let mut add = |opening: Vec<Pattern>, shape, locations: &[ParameterLocation], annotates| {
        for location in locations {
            forms.push(Form {
                opening: opening.clone(),
                shape,
                location: *location as u64,
                annotates,
            });
        }
    };
    let variables = record_variables(syntax, tokens);
    let held = variables
        .iter()
        .map(|(name, locations)| (*name, *locations))
        .chain(
            records(syntax)
                .iter()
                .map(|record| (record.opening, record.locations)),
        );
    for (opening, locations) in held {
        add(ids.opening(opening), Shape::Record, locations, false);
        for getter in getters(syntax) {
            let call = ids.opening(&format!("{opening} . {getter} ("));
            add(call, Shape::Argument, locations, false);
        }
    }
    for call in calls(syntax) {
        add(
            ids.opening(call.opening),
            Shape::Argument,
            call.locations,
            false,
        );
    }
    if syntax == Syntax::Rust {
        let call = ids.opening(". strip_prefix (");
        add(call, Shape::Stem, QUERY, false);
    }
    if syntax == Syntax::Blood {
        for reader in BLOOD_READERS {
            let call = ids.opening(&format!("{WRITTEN_OUT} {}", reader.path));
            add(call, Shape::Argument, reader.locations, false);
        }
        for binding in BLOOD_BINDINGS {
            let call = ids.opening(&format!("@{}", binding.opening));
            add(call, Shape::Argument, binding.locations, false);
        }
        for (annotation, label) in BLOOD_ANNOTATIONS {
            let opening = ids.opening(&format!("@ {}", annotation.opening));
            let shape = Shape::Labelled(ids.word_id(label));
            add(opening, shape, annotation.locations, true);
        }
    }
    let (names, labels) = annotations(syntax);
    for name in names {
        let python = syntax == Syntax::Python;
        let opening = if python {
            ids.opening(&format!("{} (", name.opening))
        } else {
            ids.opening(&format!("@ {} (", name.opening))
        };
        if !python {
            add(opening.clone(), Shape::Argument, name.locations, true);
        }
        for label in labels {
            let shape = Shape::Labelled(ids.word_id(label));
            add(opening.clone(), shape, name.locations, !python);
        }
    }
    forms
}

/// Whether comment-stripped `text` anchors a parameter called `name`.
/// `identifier` is the answer of the older rule, given on the same text.
#[must_use]
pub fn anchors(
    syntax: Syntax,
    text: &str,
    literals: &[LiteralSpan],
    name: &str,
    location: ParameterLocation,
    identifier: bool,
) -> bool {
    let raw = read(syntax, text, literals);
    let fold = location == ParameterLocation::Header;
    let mut ids = Ids::new(fold, true);
    let forms = forms(syntax, &raw, &mut ids);
    let tokens: Vec<Token> = classify(syntax, &raw)
        .iter()
        .map(|lexeme| ids.token(lexeme))
        .collect();
    param_key::anchors(&forms, location as u64, ids.id(name), identifier, &tokens)
}

/// The calls that set a header of the response, in their first argument. A call
/// on a receiver that may as well be an outgoing request is left out.
const fn header_setters(syntax: Syntax) -> &'static [&'static str] {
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
const fn request_header_calls(syntax: Syntax) -> &'static [&'static str] {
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
const fn any_receiver(syntax: Syntax) -> &'static [&'static str] {
    match syntax {
        Syntax::Go => &[". Header . Get ("],
        Syntax::Java | Syntax::Kotlin => &[". getHeader ("],
        _ => &[],
    }
}

/// Location id for response-header setters (`HeaderUse::Set`), kept isolated
/// from `ParameterLocation::Header` (`HeaderUse::Read`), mirroring Lean's
/// location separation (3 vs 2).
const HEADER_SET_LOCATION: u64 = 100;

/// Leaves out every name that no value follows: `response.header("X")` reads the
/// header, often of another service's response. In Blood, direct field values
/// of `Header { name: "...", value: "..." }` (at depth 0 of the literal) are
/// preserved so reversed field order (`Header { value: "1", name: "Retry-After" }`)
/// and multiline literals without trailing commas remain intact.
fn leave_out_getters(syntax: Syntax, tokens: &mut [Raw<'_>]) {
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
const REQUEST_OWNERS: [&str; 10] = [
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
fn deletion(syntax: Syntax, word: &str, next: Option<&Raw<'_>>) -> bool {
    match syntax {
        Syntax::Python => word == "del",
        Syntax::JavaScript => word == "delete" && matches!(next, Some(Raw::Word(_))),
        Syntax::Php => word == "unset",
        _ => false,
    }
}

/// Whether the word at `at` is a request that belongs to something else, such as
/// the `request` of `resp.request`. The words before it have been judged.
fn foreign_request(syntax: Syntax, tokens: &[Raw<'_>], at: usize) -> bool {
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
const BLOOD_MOUNTED: (&str, &str) = ("r", "req");

/// What a handler calls the parts of its request that it passes on.
const BLOOD_REQUEST_PARTS: [&str; 6] = ["req", "request", "wire", "head", "rx", "raw"];

/// Leaves out the keys that Blood's readers take from anything but the handler's
/// own request, as in `http.header_str(resp.req, rx, "X-Key")`.
fn leave_out_foreign_arguments(tokens: &mut [Raw<'_>]) {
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
            (at + len + 2, reader.before, mounted)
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
fn own_request(tokens: &[Raw<'_>], at: usize, mounted: bool) -> Option<usize> {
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
fn leave_out_other_requests(syntax: Syntax, tokens: &mut [Raw<'_>]) {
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
    explicit: Vec<(String, ConstRhs)>,
    fallback: Vec<(String, ConstRhs)>,
    alias: Vec<(String, String)>,
    getters: BTreeSet<String>,
    getter_calls: Vec<(String, String)>,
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
            if self.getters.contains(method.as_str()) {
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
fn is_binding_keyword(word: &str) -> bool {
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

fn is_upper_const_name(word: &str) -> bool {
    !word.is_empty()
        && word.bytes().any(|b| b.is_ascii_uppercase())
        && word
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn is_valid_header_literal(text: &str) -> bool {
    !text.is_empty() && !text.contains("${") && !text.contains('\n')
}

fn is_rhs_end(token: Option<&Raw<'_>>) -> bool {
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
fn parse_binding_rhs(syntax: Syntax, tokens: &[Raw<'_>], at: usize) -> Option<(ConstRhs, usize)> {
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
fn parse_getter_call<'a>(tokens: &[Raw<'a>], at: usize) -> Option<(&'a str, usize)> {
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
fn find_decl_assign(tokens: &[Raw<'_>], mut at: usize) -> Option<usize> {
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
fn parse_assign_target<'a>(tokens: &[Raw<'a>], at: usize) -> Option<(&'a str, usize)> {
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
fn is_empty_check(tokens: &[Raw<'_>], start: usize, brace: usize) -> bool {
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
fn matching_brace(tokens: &[Raw<'_>], open: usize) -> Option<usize> {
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
fn extract_from_raw(syntax: Syntax, tokens: &[Raw<'_>]) -> ExtractedBindings {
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
