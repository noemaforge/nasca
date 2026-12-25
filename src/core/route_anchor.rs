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
    /// `(`, `[` or `{`.
    Opener,
    /// `)`, `]` or `}`.
    Closer,
    /// `,`.
    Comma,
    /// An operator that builds a longer string or name: `+`, `.`, `%`, ...
    Join,
    /// Any other symbol.
    Symbol,
}

/// Whether the text after a literal extends it, so that the literal alone is
/// not the path.
fn extended(rest: &[Token]) -> bool {
    matches!(rest.first(), Some(Token::Join | Token::Literal(..)))
}

/// Whether an argument ends here.
fn ends(rest: &[Token]) -> bool {
    matches!(rest.first(), Some(Token::Comma | Token::Closer))
}

/// Whether a group's arguments include the path: as the first argument, or
/// under a path label.
fn path_argument(path: u64, body: &[Token]) -> bool {
    let mut fresh = true;
    let mut depth = 0usize;
    for (at, token) in body.iter().enumerate() {
        match token {
            Token::Opener => depth += 1,
            Token::Closer if depth == 0 => return false,
            Token::Closer => depth -= 1,
            Token::Label(kind) if depth == 0 => {
                fresh = *kind == Label::Path;
                continue;
            }
            Token::Literal(text, _)
                if depth == 0 && fresh && *text == path && !extended(&body[at + 1..]) =>
            {
                return true;
            }
            _ => {}
        }
        fresh = false;
    }
    false
}

/// Position while looking for the method among a group's arguments.
#[derive(Debug, Clone, Copy)]
struct Position {
    /// At the start of an argument or list item.
    fresh: bool,
    /// The current value can still name the method.
    live: bool,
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
        self.live && (self.labelled || (!labelled_only && is_word && self.in_list && self.fresh))
    }
}

/// Whether a group's arguments name the method.
fn method_argument(labelled_only: bool, method: u64, body: &[Token]) -> bool {
    let mut position = Position {
        fresh: true,
        live: true,
        labelled: false,
        in_list: false,
    };
    let mut depth = 0usize;
    for (at, token) in body.iter().enumerate() {
        if depth > 0 {
            match token {
                Token::Opener => depth += 1,
                Token::Closer => depth -= 1,
                _ => {}
            }
            continue;
        }
        match token {
            Token::Opener => {
                if position.live && position.fresh && !position.in_list {
                    position.in_list = true;
                } else {
                    position.fresh = false;
                    position.live = false;
                    depth = 1;
                }
            }
            Token::Closer => {
                if !position.in_list {
                    return false;
                }
                position = Position {
                    fresh: false,
                    live: false,
                    labelled: false,
                    in_list: false,
                };
            }
            Token::Comma => {
                position.fresh = true;
                position.live = true;
                position.labelled &= position.in_list;
            }
            Token::Label(kind) => {
                if *kind == Label::Method && position.fresh && !position.in_list {
                    position.live = true;
                    position.labelled = true;
                } else {
                    position.fresh = false;
                    position.live = false;
                }
            }
            Token::Word(named) | Token::Literal(_, named) => {
                let is_word = matches!(token, Token::Word(_));
                if position.names(labelled_only, is_word)
                    && *named == Some(method)
                    && ends(&body[at + 1..])
                {
                    return true;
                }
                position.fresh = false;
                position.live &= position.labelled;
            }
            Token::Join | Token::Symbol => {
                position.fresh = false;
                position.live &= position.labelled;
            }
        }
    }
    false
}

/// A group, given the method its head names.
fn group_matches(
    labelled_only: bool,
    method: u64,
    path: u64,
    head: Option<u64>,
    body: &[Token],
) -> bool {
    path_argument(path, body)
        && match head {
            Some(named) => !labelled_only && named == method,
            None => method_argument(labelled_only, method, body),
        }
}

/// A method name followed by the path without parentheses.
fn command_matches(method: u64, path: u64, named: Option<u64>, rest: &[Token]) -> bool {
    named == Some(method)
        && match rest {
            [Token::Literal(text, _), after @ ..]
            | [
                Token::Label(Label::Path),
                Token::Literal(text, _),
                after @ ..,
            ] => *text == path && !extended(after),
            _ => false,
        }
}

/// Whether some declaration in the span names both the path and the method.
/// `labelled_only` accepts only a method under a method label.
#[must_use]
pub fn anchor_matches(labelled_only: bool, method: u64, path: u64, tokens: &[Token]) -> bool {
    let mut head = None;
    for (at, token) in tokens.iter().enumerate() {
        let rest = &tokens[at + 1..];
        match token {
            Token::Opener => {
                if group_matches(labelled_only, method, path, head, rest) {
                    return true;
                }
                head = None;
            }
            Token::Word(named) => {
                if !labelled_only && command_matches(method, path, *named, rest) {
                    return true;
                }
                head = *named;
            }
            _ => head = None,
        }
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

/// Tokens of comment-stripped `text`. A literal whose content is `path` gets
/// id 1 and any other gets 0. `method_labels` are the labels that introduce a
/// method.
#[must_use]
pub fn tokenize(
    text: &str,
    literals: &[LiteralSpan],
    path: &str,
    method_labels: &[&str],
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
        if c.is_alphanumeric() || c == '_' {
            let end = text[at..]
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .map_or(text.len(), |len| at + len);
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
                tokens.push(Token::Word(method_of_word(word)));
                at = end;
            }
            continue;
        }
        at += c.len_utf8();
        tokens.extend(match c {
            '(' | '[' | '{' => Some(Token::Opener),
            ')' | ']' | '}' => Some(Token::Closer),
            ',' => Some(Token::Comma),
            '+' | '.' | '%' | '~' | '&' | '<' | '|' | '/' | '*' | '^' => Some(Token::Join),
            c if c.is_whitespace() => None,
            _ => Some(Token::Symbol),
        });
    }
    tokens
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
        let kinds = |text: &str| tokenize(text, &[], "/", &["method"]);
        assert_eq!(kinds("method = "), [Token::Label(Label::Method)]);
        assert_eq!(kinds("path:"), [Token::Label(Label::Path)]);
        assert_eq!(
            kinds("Route::get"),
            [
                Token::Word(None),
                Token::Symbol,
                Token::Symbol,
                Token::Word(Some(0))
            ]
        );
        assert_eq!(kinds("é => x").len(), 4);
    }
}
