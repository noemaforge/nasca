//! Route declarations in languages without an adapter (issue #185).
//!
//! Mirrors `formal/NascaProofs/RouteAnchor.lean`. A cited span anchors an
//! operation only when one declaration names both the path, as a whole string
//! literal, and the method. General forms accepted include:
//!
//! - **head form**: the method name is applied to the path, as in
//!   `get "/nodes"`, `router.get("/nodes", h)` or
//!   `@GetMapping(value = "/nodes")`;
//! - **argument form**: a group whose head is not itself a method name holds
//!   the path and lists the method, as in
//!   `(value = "/nodes", method = Method.GET)` or `{"/nodes", h, [get]}`;
//! - **enum form**: the method is a short enum case before the path, as in
//!   `b.add(.Get, "/nodes", 1)`.
//!
//! Specialized helpers also cover Gleam segment-list pattern arms
//! ([`segment_anchor_matches`]), Next.js App Router top-level exports
//! ([`nextjs_export_matches`], [`nextjs_route_path_from_file`]), and Django
//! inline view wrappers ([`django_inline_matches`], [`normalize_django_path`]).
//!
//! The path may also be an item of a list of string literals, as in Spring's
//! `@GetMapping({"/nodes", "/nodes/"})`, which declares each of them.
//!
//! A method name with something before it that makes it a call on a value, as
//! in `client.get("/nodes")`, `n = get("/nodes")` or `new HttpGet("/nodes")`,
//! needs a sign that it declares a route: a further argument, a block, or a
//! decorator.
//!
//! [`tokenize`] turns source text into tokens and is not part of the model.

/// What a `name:` or `name =` label introduces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    /// `path`, `value`.
    Path,
    /// `method`, `methods`, `via`.
    Method,
    /// Any other label.
    Other,
}

/// One token of a comment-stripped span. Methods and literal texts are ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    /// An identifier, with the HTTP method it spells.
    Word(Option<u64>),
    /// A string literal: its text, and the HTTP method it spells.
    Literal(u64, Option<u64>),
    /// An identifier with its `:` or `=`.
    Label(Label),
    /// `(` or `[`, or `{` (`brace`).
    Opener {
        /// Whether it is `{`.
        brace: bool,
    },
    /// `)`, `]` or `}`.
    Closer,
    /// `,`.
    Comma,
    /// An operator that builds a longer string: `+`, `%`, `|`, ...
    Join,
    /// What joins a name to its owner: `.`, `::`, `->`, or the pipe `|>`.
    Scope,
    /// `@`, or the `#` of a PHP `#[`, before an annotation.
    Decorator,
    /// `do`.
    Block,
    /// `->` when not joining a receiver to a member (Gleam pattern arms).
    Arrow,
    /// Django `require_http_methods` wrapper callee.
    HttpMethods,
    /// A keyword that takes an expression: `if`, `while`, `new`, `return`, ...
    Keyword,
    /// Any other symbol.
    Symbol,
}

/// Whether the text after a literal extends it, so that the literal alone is
/// not the path.
fn extended(rest: &[Token]) -> bool {
    matches!(
        rest.first(),
        Some(Token::Join | Token::Scope | Token::Literal(..))
    )
}

/// Whether an argument ends here.
fn ends(rest: &[Token]) -> bool {
    matches!(rest.first(), Some(Token::Comma | Token::Closer))
}

/// The tokens after the closer of the current group.
fn after_group(tokens: &[Token]) -> &[Token] {
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate() {
        match token {
            Token::Opener { .. } => depth += 1,
            Token::Closer if depth == 0 => return &tokens[at + 1..],
            Token::Closer => depth -= 1,
            _ => {}
        }
    }
    &[]
}

/// Where a group's arguments stand while looking for the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// At the first argument.
    First,
    /// After a path label.
    Path,
    /// Inside the value of a label.
    Labelled,
    /// At a later argument, when every earlier one had a label.
    Next,
    /// After an argument without a label.
    Closed,
}

/// Whether a list, read from its first item, holds only string literals, one of
/// them the path, and is a whole argument.
fn lists_path(path: u64, mut items: &[Token]) -> bool {
    let mut found = false;
    loop {
        match items {
            [Token::Literal(text, _), Token::Comma, rest @ ..] => {
                found |= *text == path;
                items = rest;
            }
            [Token::Literal(text, _), Token::Closer, rest @ ..] => {
                return (found || *text == path) && ends(rest);
            }
            // After a trailing comma.
            [Token::Closer, rest @ ..] => return found && ends(rest),
            _ => return false,
        }
    }
}

/// Whether a group's arguments include the path: as the first argument, or
/// under a path label that no argument without a label precedes. There it may
/// stand alone or in a list.
fn path_argument(path: u64, body: &[Token]) -> bool {
    let mut slot = Slot::First;
    let mut depth = 0usize;
    for (at, token) in body.iter().enumerate() {
        if depth > 0 {
            match token {
                Token::Opener { .. } => depth += 1,
                Token::Closer => depth -= 1,
                _ => {}
            }
            continue;
        }
        slot = match (token, slot) {
            (Token::Closer, _) => return false,
            (_, Slot::Closed) => Slot::Closed,
            (Token::Label(Label::Path), Slot::First | Slot::Path | Slot::Next) => Slot::Path,
            (Token::Label(_), _) => Slot::Labelled,
            (Token::Comma, Slot::Labelled) => Slot::Next,
            (Token::Comma, _) => Slot::Closed,
            (Token::Literal(text, _), Slot::First | Slot::Path)
                if *text == path && !extended(&body[at + 1..]) =>
            {
                return true;
            }
            (Token::Opener { .. }, Slot::First | Slot::Path)
                if lists_path(path, &body[at + 1..]) =>
            {
                return true;
            }
            (_, Slot::Path | Slot::Labelled) => Slot::Labelled,
            (_, Slot::First | Slot::Next) => Slot::Closed,
        };
        depth = usize::from(matches!(token, Token::Opener { .. }));
    }
    false
}

/// How much of an argument or list item has been read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Start,
    /// After `Name`, which may be qualified further.
    Name,
    /// After `Name.`.
    Scoped,
    /// The value is not a plain name or literal.
    Spent,
}

/// Position while looking for the method among a group's arguments.
#[derive(Debug, Clone, Copy)]
struct Position {
    phase: Phase,
    /// Under a method label.
    labelled: bool,
    /// Inside a list that is itself an argument.
    in_list: bool,
}

impl Position {
    /// Whether a word or literal here names the method. A name outside a
    /// method label counts only as a whole item of a list, so that a handler
    /// called `get` is not a method.
    fn names(self, labelled_only: bool, is_word: bool) -> bool {
        if self.labelled {
            self.phase == Phase::Start || (is_word && self.phase == Phase::Scoped)
        } else {
            !labelled_only && is_word && self.in_list && self.phase == Phase::Start
        }
    }

    /// Whether the value ends after the method: nothing else in the argument,
    /// and nothing after the list that holds it.
    fn value_ends(self, rest: &[Token]) -> bool {
        ends(rest) && (!self.in_list || ends(after_group(rest)))
    }
}

/// Whether a group's arguments name the method: the value of a method label
/// is a name, a qualified name or a literal, or a list of them.
fn method_argument(labelled_only: bool, method: u64, body: &[Token]) -> bool {
    let mut position = Position {
        phase: Phase::Start,
        labelled: false,
        in_list: false,
    };
    let mut depth = 0usize;
    for (at, token) in body.iter().enumerate() {
        if depth > 0 {
            match token {
                Token::Opener { .. } => depth += 1,
                Token::Closer => depth -= 1,
                _ => {}
            }
            continue;
        }
        match token {
            Token::Opener { .. } => {
                if position.phase == Phase::Start && !position.in_list {
                    position.in_list = true;
                } else {
                    position.phase = Phase::Spent;
                    depth = 1;
                }
            }
            Token::Closer => {
                if !position.in_list {
                    return false;
                }
                position = Position {
                    phase: Phase::Spent,
                    labelled: false,
                    in_list: false,
                };
            }
            Token::Comma => {
                position.phase = Phase::Start;
                position.labelled &= position.in_list;
            }
            Token::Label(Label::Method) if position.phase == Phase::Start && !position.in_list => {
                position.labelled = true;
            }
            Token::Word(named) | Token::Literal(_, named) => {
                let is_word = matches!(token, Token::Word(_));
                if position.names(labelled_only, is_word)
                    && *named == Some(method)
                    && position.value_ends(&body[at + 1..])
                {
                    return true;
                }
                position.phase = match position.phase {
                    Phase::Start | Phase::Scoped if is_word => Phase::Name,
                    _ => Phase::Spent,
                };
            }
            Token::Scope => {
                position.phase = match position.phase {
                    Phase::Start | Phase::Name => Phase::Scoped,
                    _ => Phase::Spent,
                };
            }
            Token::Label(_)
            | Token::Join
            | Token::Decorator
            | Token::Block
            | Token::Arrow
            | Token::HttpMethods
            | Token::Keyword
            | Token::Symbol => position.phase = Phase::Spent,
        }
    }
    false
}

/// Whether a group has another argument besides its first. A trailing comma
/// adds none.
fn further_argument(body: &[Token]) -> bool {
    let mut depth = 0usize;
    for (at, token) in body.iter().enumerate() {
        match token {
            Token::Opener { .. } => depth += 1,
            Token::Closer if depth == 0 => return false,
            Token::Closer => depth -= 1,
            Token::Comma if depth == 0 => {
                let rest = &body[at + 1..];
                if !rest.is_empty() && !ends(rest) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// The previous token, as far as it matters to a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Before {
    /// `@` or `#`, or the `[` of `#[`.
    Decorator,
    /// `.`, `::`, `->`.
    Scope,
    /// Something else that takes the name's value: a label, an operator, or a
    /// keyword.
    Value,
    Other,
}

/// What precedes a token of the span.
#[derive(Debug, Clone, Copy)]
struct Context {
    before: Before,
    /// The method that the previous token names.
    head: Option<u64>,
    /// That name is a call on a value or part of an expression.
    bound: bool,
    /// The current qualified name follows a decorator.
    decorated: bool,
    /// A keyword was read, so that the next block may belong to it.
    keyword: bool,
}

impl Context {
    /// The context after a token.
    fn after(self, token: &Token) -> Self {
        let plain = Self {
            before: Before::Other,
            head: None,
            bound: false,
            decorated: false,
            keyword: self.keyword,
        };
        match token {
            Token::Word(named) => Self {
                head: *named,
                bound: matches!(self.before, Before::Scope | Before::Value),
                decorated: self.decorated
                    && matches!(self.before, Before::Scope | Before::Decorator),
                ..plain
            },
            Token::Scope => Self {
                before: Before::Scope,
                head: None,
                ..self
            },
            Token::Decorator => Self {
                before: Before::Decorator,
                decorated: true,
                ..plain
            },
            Token::Opener { brace } => {
                let decorated = self.before == Before::Decorator;
                Self {
                    before: if decorated {
                        Before::Decorator
                    } else {
                        Before::Other
                    },
                    decorated,
                    keyword: self.keyword && !brace,
                    ..plain
                }
            }
            Token::Label(_) | Token::Join => Self {
                before: Before::Value,
                ..plain
            },
            Token::Keyword => Self {
                before: Before::Value,
                keyword: true,
                ..plain
            },
            Token::Block => Self {
                keyword: false,
                ..plain
            },
            Token::Literal(..)
            | Token::Closer
            | Token::Comma
            | Token::Arrow
            | Token::HttpMethods
            | Token::Symbol => plain,
        }
    }

    /// Whether a block that starts at `rest` belongs to the call before it.
    fn owns_block(self, rest: &[Token]) -> bool {
        !self.keyword
            && matches!(
                rest.first(),
                Some(Token::Opener { brace: true } | Token::Block)
            )
    }
}

/// Whether a group starts with the method as an enum case and then the path, and
/// goes on as a declaration does: `b.add(.Get, "/nodes", 0)` or
/// `app.on(.GET, "/nodes") { ... }`. A second literal after the path may be
/// more of the path, so it refuses. A qualified name does not count, because
/// `requestMatchers(HttpMethod.GET, "/nodes", ...)` declares no route.
fn enum_form(method: u64, path: u64, context: Context, body: &[Token]) -> bool {
    match body {
        [
            Token::Scope,
            Token::Word(named),
            Token::Comma,
            Token::Literal(text, _),
            rest @ ..,
        ] => {
            *named == Some(method)
                && *text == path
                && !extended(rest)
                && !matches!(rest, [Token::Comma, Token::Literal(..), ..])
                && (further_argument(rest) || context.owns_block(after_group(rest)))
        }
        _ => false,
    }
}

/// A group, given what precedes it.
fn group_matches(
    labelled_only: bool,
    method: u64,
    path: u64,
    context: Context,
    body: &[Token],
) -> bool {
    let declares = path_argument(path, body)
        && match context.head {
            Some(named) => {
                !labelled_only
                    && named == method
                    && (!context.bound
                        || context.decorated
                        || further_argument(body)
                        || context.owns_block(after_group(body)))
            }
            None => method_argument(labelled_only, method, body),
        };
    declares || (!labelled_only && context.head.is_none() && enum_form(method, path, context, body))
}

/// Whether something after the path of a call without parentheses shows that
/// it declares a route.
fn command_declares(context: Context, after: &[Token]) -> bool {
    !context.bound
        || context.owns_block(after)
        || matches!(
            after,
            [Token::Comma, _, ..] | [Token::Opener { brace: false }, ..]
        )
}

/// A method name followed by the path without parentheses. `context` is the
/// one after the name.
fn command_matches(method: u64, path: u64, context: Context, rest: &[Token]) -> bool {
    context.head == Some(method)
        && match rest {
            [Token::Literal(text, _), after @ ..]
            | [
                Token::Label(Label::Path),
                Token::Literal(text, _),
                after @ ..,
            ] => *text == path && !extended(after) && command_declares(context, after),
            _ => false,
        }
}

/// Whether some declaration in the span names both the path and the method.
/// `labelled_only` accepts only a method under a method label.
#[must_use]
pub fn anchor_matches(labelled_only: bool, method: u64, path: u64, tokens: &[Token]) -> bool {
    let mut context = Context {
        before: Before::Other,
        head: None,
        bound: false,
        decorated: false,
        keyword: false,
    };
    for (at, token) in tokens.iter().enumerate() {
        let rest = &tokens[at + 1..];
        let next = context.after(token);
        let found = match token {
            Token::Opener { .. } => group_matches(labelled_only, method, path, context, rest),
            Token::Word(_) => !labelled_only && command_matches(method, path, next, rest),
            _ => false,
        };
        if found {
            return true;
        }
        context = next;
    }
    false
}

const METHODS: [&str; 8] = [
    "get", "post", "put", "delete", "patch", "options", "head", "trace",
];

/// Id of an HTTP method, or `None` for an unknown one.
#[must_use]
pub fn method_id(method: &str) -> Option<u64> {
    METHODS
        .iter()
        .position(|name| name.eq_ignore_ascii_case(method))
        .map(|at| at as u64)
}

/// The method spelled `get`, `GET` or `Get`.
fn plain_method(word: &str) -> Option<u64> {
    let uniform = word.chars().all(|c| c.is_ascii_lowercase())
        || word.chars().all(|c| c.is_ascii_uppercase());
    if uniform {
        method_id(word)
    } else {
        capitalized_method(word)
    }
}

/// The method spelled `Get`.
fn capitalized_method(word: &str) -> Option<u64> {
    let mut chars = word.chars();
    (chars.next()?.is_ascii_uppercase() && chars.all(|c| c.is_ascii_lowercase()))
        .then(|| method_id(word))
        .flatten()
}

/// The method an identifier spells, alone or as `GetMapping`, `MapGet` or
/// `HttpGet`. `getNodes` spells none.
fn method_of_word(word: &str) -> Option<u64> {
    plain_method(word).or_else(|| {
        [
            word.strip_suffix("Mapping"),
            word.strip_prefix("Map"),
            word.strip_prefix("Http"),
        ]
        .into_iter()
        .flatten()
        .find_map(capitalized_method)
    })
}

/// Byte offsets of one string literal's opening quote and content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiteralSpan {
    /// First byte of the literal, its opening quote.
    pub start: usize,
    /// First byte of the content.
    pub content_start: usize,
    /// First byte after the content.
    pub content_end: usize,
    /// First byte after the literal.
    pub end: usize,
}

/// Words that take the expression after them.
const KEYWORDS: [&str; 20] = [
    "and", "await", "case", "elif", "elsif", "for", "guard", "if", "in", "match", "new", "not",
    "or", "return", "switch", "unless", "until", "when", "while", "yield",
];

/// Tokens of comment-stripped `text`. A literal whose content is `path` gets
/// id 1 and any other gets 0. `method_labels` are the labels that introduce a
/// method. `annotations` says that `@` starts an annotation, not a variable.
#[must_use]
pub fn tokenize(
    text: &str,
    literals: &[LiteralSpan],
    path: &str,
    method_labels: &[&str],
    annotations: bool,
) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut literals = literals.iter().peekable();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if let Some(literal) = literals.next_if(|literal| literal.start <= at) {
            if literal.start == at && literal.end > at {
                let content = &text[literal.content_start..literal.content_end];
                tokens.push(Token::Literal(
                    u64::from(content == path),
                    plain_method(content),
                ));
                at = literal.end;
            }
            continue;
        }
        if is_name(c) {
            let end = name_end(text, at);
            let word = &text[at..end];
            if let Some(after) = label_end(text, end) {
                tokens.push(Token::Label(if ["path", "value"].contains(&word) {
                    Label::Path
                } else if method_labels.contains(&word) {
                    Label::Method
                } else {
                    Label::Other
                }));
                at = after;
            } else {
                tokens.push(if word == "do" {
                    Token::Block
                } else if KEYWORDS.contains(&word) {
                    Token::Keyword
                } else {
                    Token::Word(method_of_word(word))
                });
                at = end;
            }
            continue;
        }
        let rest = &text[at + c.len_utf8()..];
        // An operator directly before a name.
        let before_name = |operator: &str| {
            text[at..]
                .strip_prefix(operator)
                .is_some_and(|rest| rest.starts_with(is_name))
        };
        let (token, len) = match c {
            '(' | '[' => (Token::Opener { brace: false }, 1),
            '{' => (Token::Opener { brace: true }, 1),
            ')' | ']' | '}' => (Token::Closer, 1),
            ',' => (Token::Comma, 1),
            '|' if rest.starts_with('>') => (Token::Scope, 2),
            ':' if rest.starts_with(':') => (Token::Scope, 2),
            '-' if before_name("->") => (Token::Scope, 2),
            // `client.<Node>get(...)`.
            '>' if before_name(">") => (Token::Scope, 1),
            '.' => (Token::Scope, 1),
            // A backslash at the end of a line continues it.
            '\\' if rest.trim_start_matches([' ', '\t', '\r']).starts_with('\n')
                && !rest.trim().is_empty() =>
            {
                at += 1;
                continue;
            }
            '\\' if rest.trim().is_empty() => (Token::Join, 1),
            '\\' => (Token::Scope, 1),
            // Not Kotlin's `this@Name`.
            '@' if annotations && !text[..at].ends_with(is_name) => (Token::Decorator, 1),
            '#' if rest.starts_with('[') => (Token::Decorator, 1),
            // A Ruby or Elixir symbol names what it spells.
            ':' if before_name(":") => {
                let end = name_end(text, at + 1);
                (Token::Word(plain_method(&text[at + 1..end])), end - at)
            }
            '=' if rest.starts_with(['=', '>', '~']) => (Token::Symbol, 2),
            // An assignment to something that is not a plain name.
            '=' if !text[..at].ends_with(['<', '>', '!']) => (Token::Label(Label::Other), 1),
            '<' if rest.starts_with('-') => (Token::Label(Label::Other), 2),
            '+' | '%' | '~' | '&' | '<' | '|' | '/' | '*' | '^' => (Token::Join, 1),
            c if c.is_whitespace() => {
                at += c.len_utf8();
                continue;
            }
            c => (Token::Symbol, c.len_utf8()),
        };
        tokens.push(token);
        at += len;
    }
    tokens
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// End of the name that starts at `at`.
fn name_end(text: &str, at: usize) -> usize {
    text[at..]
        .find(|c: char| !is_name(c))
        .map_or(text.len(), |len| at + len)
}

/// End of the `:` or `=` that makes the word ending at `end` a label. `::`,
/// `:=`, `==`, `=>` and `=~` are operators.
fn label_end(text: &str, end: usize) -> Option<usize> {
    let rest = text[end..].trim_start();
    let mut chars = rest.chars();
    let mark = chars.next()?;
    let next = chars.next();
    let label = match mark {
        ':' => !matches!(next, Some(':' | '=')),
        '=' => !matches!(next, Some('=' | '>' | '~')),
        _ => false,
    };
    label.then(|| text.len() - rest.len() + 1)
}

// ---------------------------------------------------------------------------
// Gleam segment-list pattern arms
// ---------------------------------------------------------------------------

/// Consume a method name or a single-qualified method name (`http.Get`),
/// returning the remaining tokens.
fn match_qual_method(method: u64, tokens: &[Token]) -> Option<&[Token]> {
    match tokens {
        [
            Token::Word(None),
            Token::Scope,
            Token::Word(named),
            rest @ ..,
        ]
        | [Token::Word(named), rest @ ..] => (*named == Some(method)).then_some(rest),
        _ => None,
    }
}

/// Match a Gleam list pattern of exact path segments against `segments`,
/// returning the tokens after the closing `]`.
fn match_segments<'a>(segments: &[Option<u64>], tokens: &'a [Token]) -> Option<&'a [Token]> {
    match (segments, tokens) {
        ([], [Token::Closer, rest @ ..]) => Some(rest),
        ([None], [Token::Word(None), Token::Closer, rest @ ..])
        | ([None], [Token::Word(None), Token::Comma, Token::Closer, rest @ ..]) => Some(rest),
        ([Some(s)], [Token::Literal(t, _), Token::Closer, rest @ ..])
        | ([Some(s)], [Token::Literal(t, _), Token::Comma, Token::Closer, rest @ ..]) => {
            (*t == *s).then_some(rest)
        }
        ([None, more @ ..], [Token::Word(None), Token::Comma, rest @ ..]) if !more.is_empty() => {
            match_segments(more, rest)
        }
        ([Some(s), more @ ..], [Token::Literal(t, _), Token::Comma, rest @ ..])
            if !more.is_empty() =>
        {
            if *t == *s {
                match_segments(more, rest)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Whether a Gleam pattern arm starts here in method-first or path-first form
/// and ends with `->`.
fn segment_arm_at(method: u64, segments: &[Option<u64>], tokens: &[Token]) -> bool {
    let method_first = match match_qual_method(method, tokens) {
        Some([Token::Comma, Token::Opener { brace: false }, after @ ..]) => {
            matches!(match_segments(segments, after), Some([Token::Arrow, ..]))
        }
        _ => false,
    };
    let path_first = match tokens {
        [Token::Opener { brace: false }, after @ ..] => match match_segments(segments, after) {
            Some([Token::Comma, after_comma @ ..]) => matches!(
                match_qual_method(method, after_comma),
                Some([Token::Arrow, ..])
            ),
            _ => false,
        },
        _ => false,
    };
    method_first || path_first
}

fn after_for_seg(token: &Token) -> bool {
    !matches!(
        token,
        Token::Label(_) | Token::Join | Token::Scope | Token::Word(_) | Token::Literal(..)
    )
}

/// Whether a span contains a Gleam segment-list pattern arm matching `method`
/// and `segments`.
#[must_use]
pub fn segment_anchor_matches(method: u64, segments: &[Option<u64>], tokens: &[Token]) -> bool {
    let mut can_start = true;
    for (at, token) in tokens.iter().enumerate() {
        if can_start && segment_arm_at(method, segments, &tokens[at..]) {
            return true;
        }
        can_start = after_for_seg(token);
    }
    false
}

/// Tokenize Gleam source text for [`segment_anchor_matches`]: `->` always
/// produces [`Token::Arrow`], and each string literal whose content matches a
/// segment name in `segment_names` receives that segment's 1-based id (else 0).
#[must_use]
pub fn tokenize_segments(
    text: &str,
    literals: &[LiteralSpan],
    segment_names: &[&str],
) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut literals = literals.iter().peekable();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if let Some(literal) = literals.next_if(|literal| literal.start <= at) {
            if literal.start == at && literal.end > at {
                let content = &text[literal.content_start..literal.content_end];
                let seg_id = segment_names
                    .iter()
                    .position(|name| *name == content)
                    .map_or(0, |idx| (idx as u64) + 1);
                tokens.push(Token::Literal(seg_id, plain_method(content)));
                at = literal.end;
            }
            continue;
        }
        if is_name(c) {
            let end = name_end(text, at);
            let word = &text[at..end];
            if let Some(after) = label_end(text, end) {
                tokens.push(Token::Label(Label::Other));
                at = after;
            } else {
                tokens.push(if KEYWORDS.contains(&word) {
                    Token::Keyword
                } else {
                    Token::Word(capitalized_method(word))
                });
                at = end;
            }
            continue;
        }
        let rest = &text[at + c.len_utf8()..];
        let (token, len) = match c {
            '(' | '[' => (Token::Opener { brace: false }, 1),
            '{' => (Token::Opener { brace: true }, 1),
            ')' | ']' | '}' => (Token::Closer, 1),
            ',' => (Token::Comma, 1),
            '-' if rest.starts_with('>') => (Token::Arrow, 2),
            '.' => (Token::Scope, 1),
            '=' if rest.starts_with(['=', '>']) => (Token::Symbol, 2),
            '=' => (Token::Label(Label::Other), 1),
            '+' | '%' | '~' | '&' | '<' | '|' | '/' | '*' | '^' => (Token::Join, 1),
            c if c.is_whitespace() => {
                at += c.len_utf8();
                continue;
            }
            c => (Token::Symbol, c.len_utf8()),
        };
        tokens.push(token);
        at += len;
    }
    tokens
}

// ---------------------------------------------------------------------------
// Next.js App Router exports
// ---------------------------------------------------------------------------

/// One token for top-level Next.js App Router export detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportToken {
    /// `export`.
    ExportKw,
    /// `async`.
    AsyncKw,
    /// `function`.
    FunctionKw,
    /// `const`, `let`, or `var`.
    VarDecl,
    /// `as`.
    AsKw,
    /// An identifier, with the uppercase HTTP method it spells.
    Word(Option<u64>),
    /// `(` or `[`.
    Opener,
    /// `)` or `]`.
    Closer,
    /// `{`.
    BraceOpen,
    /// `}`.
    BraceClose,
    /// `=`.
    Assign,
    /// `,`.
    Comma,
    /// `:`.
    Colon,
    /// `;`.
    Semi,
    /// `.`.
    Dot,
    /// Any other token.
    Other,
}

fn after_colon_assign(tokens: &[ExportToken]) -> bool {
    let mut depth = 0usize;
    for token in tokens {
        match token {
            ExportToken::Assign if depth == 0 => return true,
            ExportToken::Semi
            | ExportToken::ExportKw
            | ExportToken::FunctionKw
            | ExportToken::VarDecl
            | ExportToken::Closer
            | ExportToken::BraceClose
                if depth == 0 =>
            {
                return false;
            }
            ExportToken::Opener | ExportToken::BraceOpen => depth += 1,
            ExportToken::Closer | ExportToken::BraceClose => depth -= 1,
            _ => {}
        }
    }
    false
}

fn export_list_matches(method: u64, mut tokens: &[ExportToken]) -> bool {
    loop {
        match tokens {
            [
                ExportToken::Word(_),
                ExportToken::AsKw,
                ExportToken::Word(named),
                ExportToken::Comma,
                ExportToken::BraceClose,
                ..,
            ] => return *named == Some(method),
            [
                ExportToken::Word(_),
                ExportToken::AsKw,
                ExportToken::Word(named),
                ExportToken::Comma,
                rest @ ..,
            ] => {
                if *named == Some(method) {
                    return true;
                }
                tokens = rest;
            }
            [
                ExportToken::Word(_),
                ExportToken::AsKw,
                ExportToken::Word(named),
                ExportToken::BraceClose,
                ..,
            ] => return *named == Some(method),
            [
                ExportToken::Word(named),
                ExportToken::Comma,
                ExportToken::BraceClose,
                ..,
            ] => return *named == Some(method),
            [ExportToken::Word(named), ExportToken::Comma, rest @ ..] => {
                if *named == Some(method) {
                    return true;
                }
                tokens = rest;
            }
            [ExportToken::Word(named), ExportToken::BraceClose, ..] => {
                return *named == Some(method);
            }
            _ => return false,
        }
    }
}

fn nextjs_export_at(method: u64, tokens: &[ExportToken]) -> bool {
    match tokens {
        [
            ExportToken::ExportKw,
            ExportToken::AsyncKw,
            ExportToken::FunctionKw,
            ExportToken::Word(named),
            ExportToken::Opener,
            ..,
        ]
        | [
            ExportToken::ExportKw,
            ExportToken::FunctionKw,
            ExportToken::Word(named),
            ExportToken::Opener,
            ..,
        ]
        | [
            ExportToken::ExportKw,
            ExportToken::VarDecl,
            ExportToken::Word(named),
            ExportToken::Assign,
            ..,
        ] => *named == Some(method),
        [
            ExportToken::ExportKw,
            ExportToken::VarDecl,
            ExportToken::Word(named),
            ExportToken::Colon,
            rest @ ..,
        ] => *named == Some(method) && after_colon_assign(rest),
        [ExportToken::ExportKw, ExportToken::BraceOpen, rest @ ..] => {
            export_list_matches(method, rest)
        }
        _ => false,
    }
}

/// Whether a tokenized JS/TS file exports a Next.js App Router handler for
/// `method` at top level.
#[must_use]
pub fn nextjs_export_matches(method: u64, tokens: &[ExportToken]) -> bool {
    let mut depth = 0usize;
    let mut after_dot = false;
    for (at, token) in tokens.iter().enumerate() {
        if depth == 0 && !after_dot && nextjs_export_at(method, &tokens[at..]) {
            return true;
        }
        match token {
            ExportToken::Opener | ExportToken::BraceOpen => {
                depth += 1;
                after_dot = false;
            }
            ExportToken::Closer | ExportToken::BraceClose => {
                depth = depth.saturating_sub(1);
                after_dot = false;
            }
            ExportToken::Dot if depth == 0 => after_dot = true,
            _ => after_dot = false,
        }
    }
    false
}

/// Tokenize comment-stripped JS/TS text into [`ExportToken`]s for
/// [`nextjs_export_matches`]. Only uppercase HTTP method identifiers
/// (`GET`, `POST`, ...) carry a method id.
#[must_use]
pub fn tokenize_js_exports(text: &str, literals: &[LiteralSpan]) -> Vec<ExportToken> {
    let mut tokens = Vec::new();
    let mut literals = literals.iter().peekable();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if let Some(literal) = literals.next_if(|literal| literal.start <= at) {
            if literal.start == at && literal.end > at {
                tokens.push(ExportToken::Other);
                at = literal.end;
            }
            continue;
        }
        if is_name(c) {
            let end = name_end(text, at);
            let word = &text[at..end];
            tokens.push(match word {
                "export" => ExportToken::ExportKw,
                "async" => ExportToken::AsyncKw,
                "function" => ExportToken::FunctionKw,
                "const" | "let" | "var" => ExportToken::VarDecl,
                "as" => ExportToken::AsKw,
                _ => {
                    let upper = word
                        .chars()
                        .all(|ch| ch.is_ascii_uppercase())
                        .then(|| method_id(word))
                        .flatten();
                    ExportToken::Word(upper)
                }
            });
            at = end;
            continue;
        }
        let rest = &text[at + c.len_utf8()..];
        let (token, len) = match c {
            '(' | '[' => (ExportToken::Opener, 1),
            ')' | ']' => (ExportToken::Closer, 1),
            '{' => (ExportToken::BraceOpen, 1),
            '}' => (ExportToken::BraceClose, 1),
            '=' if rest.starts_with(['=', '>']) => (ExportToken::Other, 2),
            '=' => (ExportToken::Assign, 1),
            ',' => (ExportToken::Comma, 1),
            ':' => (ExportToken::Colon, 1),
            ';' => (ExportToken::Semi, 1),
            '.' => (ExportToken::Dot, 1),
            c if c.is_whitespace() => {
                at += c.len_utf8();
                continue;
            }
            c => (ExportToken::Other, c.len_utf8()),
        };
        tokens.push(token);
        at += len;
    }
    tokens
}

/// Derive the canonical Next.js App Router route template from a repo-relative
/// file path such as `app/nodes/route.ts`, `src/app/api/nodes/[id]/route.ts`,
/// or `app/(marketing)/nodes/route.tsx`.
///
/// Strips `(group)` segments, maps `[id]`, `[...slug]`, and `[[...slug]]` to
/// `{id}` / `{slug}`, and fails closed (`None`) for non-route files, `@slot`
/// parallel routes, and intercepting route segments (`(.)`, `(..)`, `(...)`).
#[must_use]
pub fn nextjs_route_path_from_file(file: &str) -> Option<String> {
    let normalized = file.replace('\\', "/");
    let normalized = normalized.strip_prefix("./").unwrap_or(&normalized);
    let (dir, filename) = normalized.rsplit_once('/')?;
    let (stem, ext) = filename.rsplit_once('.')?;
    if stem != "route" || !matches!(ext, "ts" | "tsx" | "js" | "jsx" | "mjs" | "mts") {
        return None;
    }
    let dir = dir.strip_prefix("src/").unwrap_or(dir);
    let rest = if dir == "app" {
        ""
    } else {
        dir.strip_prefix("app/")?
    };
    let mut out_segments = Vec::new();
    for seg in rest.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." {
            return None;
        }
        // Parallel route slots and intercepting routes fail closed.
        if seg.starts_with('@')
            || seg.starts_with("(.)")
            || seg.starts_with("(..)")
            || seg.starts_with("(...)")
        {
            return None;
        }
        // Route groups are omitted from the URL path (must be one balanced group).
        if seg.starts_with('(')
            && seg.ends_with(')')
            && seg.len() >= 2
            && !seg[1..seg.len() - 1].contains(['(', ')'])
        {
            continue;
        }
        if let Some(inner) = seg
            .strip_prefix("[[...")
            .and_then(|s| s.strip_suffix("]]"))
            .or_else(|| seg.strip_prefix("[...").and_then(|s| s.strip_suffix(']')))
            .or_else(|| seg.strip_prefix('[').and_then(|s| s.strip_suffix(']')))
        {
            if inner.is_empty() || inner.contains(['[', ']', '/', '.']) {
                return None;
            }
            out_segments.push(format!("{{{inner}}}"));
        } else {
            out_segments.push(seg.to_owned());
        }
    }
    if out_segments.is_empty() {
        Some("/".to_owned())
    } else {
        Some(format!("/{}", out_segments.join("/")))
    }
}

// ---------------------------------------------------------------------------
// Django inline view wrappers and path normalization
// ---------------------------------------------------------------------------

fn method_in_string_list_rest(method: u64, mut tokens: &[Token]) -> Option<&[Token]> {
    let mut found = false;
    loop {
        match tokens {
            [Token::Literal(_, named), Token::Comma, rest @ ..] => {
                found |= *named == Some(method);
                tokens = rest;
            }
            [Token::Literal(_, named), Token::Closer, rest @ ..] => {
                return (found || *named == Some(method)).then_some(rest);
            }
            [Token::Closer, rest @ ..] => return found.then_some(rest),
            _ => return None,
        }
    }
}

fn skip_first_arg(tokens: &[Token]) -> Option<&[Token]> {
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate() {
        match token {
            Token::Opener { .. } => depth += 1,
            Token::Closer if depth == 0 => return None,
            Token::Closer => depth -= 1,
            Token::Comma if depth == 0 => return Some(&tokens[at + 1..]),
            _ => {}
        }
    }
    None
}

fn django_view_method(method: u64, tokens: &[Token]) -> bool {
    match tokens {
        [
            Token::HttpMethods,
            Token::Opener { brace: false },
            Token::Opener { brace: false },
            list_body @ ..,
        ] => matches!(
            method_in_string_list_rest(method, list_body),
            Some([Token::Closer, Token::Opener { brace: false }, ..])
        ),
        [Token::Word(named), Token::Opener { brace: false }, ..] => *named == Some(method),
        _ => false,
    }
}

fn django_inline_at(method: u64, path: u64, tokens: &[Token]) -> bool {
    match tokens {
        [Token::Word(None), Token::Opener { brace: false }, body @ ..] => {
            path_argument(path, body)
                && skip_first_arg(body).is_some_and(|view_arg| django_view_method(method, view_arg))
        }
        _ => false,
    }
}

/// Whether a `path(...)` or `re_path(...)` call starting at offset 0 declares
/// `path` in its first argument and wraps its view argument with `method`.
#[must_use]
pub fn django_inline_matches(method: u64, path: u64, tokens: &[Token]) -> bool {
    django_inline_at(method, path, tokens)
}

/// Normalize a Django `path()` / `urls.py` route string (`nodes/<int:id>/`,
/// `users/<str:a>-<str:b>/`, `/nodes`) to OpenAPI template form (`/nodes/{id}`,
/// `/users/{a}-{b}`, `/nodes`).
#[must_use]
pub fn normalize_django_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let trimmed = trimmed.strip_prefix('^').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix('$').unwrap_or(trimmed);
    let with_slash = if trimmed.starts_with('/') {
        trimmed.to_owned()
    } else {
        format!("/{trimmed}")
    };
    let mut out_segments = Vec::new();
    for seg in with_slash.split('/') {
        if seg.is_empty() {
            continue;
        }
        let mut rendered = String::with_capacity(seg.len());
        let mut rest = seg;
        while let Some(open) = rest.find('<') {
            rendered.push_str(&rest[..open]);
            let after_open = &rest[open + 1..];
            if let Some(close) = after_open.find('>') {
                let inner = &after_open[..close];
                let name = inner.rsplit_once(':').map_or(inner, |(_, name)| name);
                if !name.is_empty() {
                    rendered.push('{');
                    rendered.push_str(name);
                    rendered.push('}');
                } else {
                    rendered.push('<');
                    rendered.push_str(inner);
                    rendered.push('>');
                }
                rest = &after_open[close + 1..];
            } else {
                rendered.push('<');
                rest = after_open;
                break;
            }
        }
        rendered.push_str(rest);
        out_segments.push(rendered);
    }
    if out_segments.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", out_segments.join("/"))
    }
}

/// Tokenize comment-stripped Python text for [`django_inline_matches`],
/// tagging only Django method wrapper names (`require_GET`, `require_POST`,
/// `require_http_methods`, and `require_safe` when seeking GET or HEAD) so
/// bare handler names like `views.get(...)` never match.
#[must_use]
pub fn tokenize_django_inline(
    text: &str,
    literals: &[LiteralSpan],
    path: &str,
    target_method: u64,
) -> Vec<Token> {
    let get_id = method_id("GET");
    let head_id = method_id("HEAD");
    let post_id = method_id("POST");
    let target_trim = if path == "/" {
        "/"
    } else {
        path.trim_end_matches('/')
    };
    let mut tokens = Vec::new();
    let mut literals = literals.iter().peekable();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if let Some(&literal) = literals.peek() {
            if literal.start < at {
                literals.next();
                continue;
            }
            if literal.start == at
                || (literal.start - at <= 2
                    && python_prefix_len(&text[at..literal.start]).is_some())
            {
                literals.next();
                if literal.end > literal.start {
                    let content = &text[literal.content_start..literal.content_end];
                    let norm = normalize_django_path(content);
                    let is_path = content == path || norm == target_trim;
                    tokens.push(Token::Literal(u64::from(is_path), plain_method(content)));
                    at = literal.end;
                    continue;
                }
            }
        }
        if is_name(c) {
            let end = name_end(text, at);
            let word = &text[at..end];
            if let Some(after) = label_end(text, end) {
                tokens.push(Token::Label(if word == "route" || word == "path" {
                    Label::Path
                } else {
                    Label::Other
                }));
                at = after;
            } else if word == "require_http_methods" {
                tokens.push(Token::HttpMethods);
                at = end;
            } else {
                let method = match word {
                    "require_GET" => get_id,
                    "require_POST" => post_id,
                    "require_safe"
                        if Some(target_method) == get_id || Some(target_method) == head_id =>
                    {
                        Some(target_method)
                    }
                    _ => None,
                };
                tokens.push(if KEYWORDS.contains(&word) {
                    Token::Keyword
                } else {
                    Token::Word(method)
                });
                at = end;
            }
            continue;
        }
        let rest = &text[at + c.len_utf8()..];
        let (token, len) = match c {
            '(' | '[' => (Token::Opener { brace: false }, 1),
            '{' => (Token::Opener { brace: true }, 1),
            ')' | ']' | '}' => (Token::Closer, 1),
            ',' => (Token::Comma, 1),
            '.' => (Token::Scope, 1),
            '=' if rest.starts_with(['=', '>']) => (Token::Symbol, 2),
            '=' => (Token::Label(Label::Other), 1),
            '+' | '%' | '~' | '&' | '<' | '|' | '/' | '*' | '^' => (Token::Join, 1),
            c if c.is_whitespace() => {
                at += c.len_utf8();
                continue;
            }
            c => (Token::Symbol, c.len_utf8()),
        };
        tokens.push(token);
        at += len;
    }
    tokens
}

fn python_prefix_len(prefix: &str) -> Option<usize> {
    if prefix.len() > 2 || !prefix.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let lower = prefix.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "r" | "b" | "u" | "f" | "rb" | "br" | "rf" | "fr"
    )
    .then_some(prefix.len())
}

#[cfg(test)]
mod tests;
