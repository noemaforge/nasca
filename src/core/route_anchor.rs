//! Route declarations in languages without an adapter (issue #185).
//!
//! Mirrors `formal/NascaProofs/RouteAnchor.lean`. A cited span anchors an
//! operation only when one declaration names both the path, as a whole string
//! literal, and the method. Two forms are accepted:
//!
//! - **head form**: the method name is applied to the path, as in
//!   `get "/nodes"`, `router.get("/nodes", h)` or
//!   `@GetMapping(value = "/nodes")`;
//! - **argument form**: a group whose head is not itself a method name holds
//!   the path and lists the method, as in
//!   `(value = "/nodes", method = Method.GET)` or `{"/nodes", h, [get]}`.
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
            Token::Literal(..) | Token::Closer | Token::Comma | Token::Symbol => plain,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_names_are_whole_words_or_known_affixes() {
        for word in ["get", "GET", "Get", "GetMapping", "MapGet", "HttpGet"] {
            assert_eq!(method_of_word(word), method_id("GET"), "{word}");
        }
        for word in [
            "getNodes",
            "gEt",
            "Getter",
            "MapGetter",
            "forget",
            "mapget",
            "Map",
        ] {
            assert_eq!(method_of_word(word), None, "{word}");
        }
    }

    #[test]
    fn labels_are_not_operators() {
        let kinds = |text: &str| tokenize(text, &[], "/", &["method"], false);
        assert_eq!(kinds("method = "), [Token::Label(Label::Method)]);
        assert_eq!(kinds("path:"), [Token::Label(Label::Path)]);
        assert_eq!(
            kinds("Route::get"),
            [Token::Word(None), Token::Scope, Token::Word(Some(0))]
        );
        assert_eq!(kinds("é => x").len(), 3);
        assert_eq!(kinds("[:get]")[1], Token::Word(Some(0)));
        assert_eq!(kinds("a->get")[1], Token::Scope);
        assert_eq!(kinds("a -> get").len(), 4);
    }
}
