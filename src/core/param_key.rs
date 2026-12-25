//! The key a handler reads, not the variable it is stored in (issue #162).
//!
//! Mirrors `formal/NascaProofs/ParamKey.lean`. In
//! `let limit = query.strip_prefix("max=")` the service reads `max`, so a
//! parameter called `limit` must not be anchored by the variable.
//!
//! - A key that a [`Form`] reads anchors the parameter.
//! - A name that the code binds to the result of such a lookup does not, unless
//!   some lookup reads that name too, or the name is itself passed as a string.
//! - Any other name is left to the older identifier rule.
//!
//! [`crate::core::param_source`] turns source text into tokens and forms. It is
//! outside the model and keeps the contract that the model's comment states.

/// One token of a comment-stripped span. Texts are ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    /// An identifier.
    Word(u64),
    /// A string literal or symbol.
    Literal {
        /// Its text.
        text: u64,
        /// Its text without a final `=`, if it has one.
        stem: Option<u64>,
    },
    /// `.`, `?.`, `::` or `->`.
    Scope,
    /// What gives these names to what follows it.
    Binder(Vec<u64>),
    /// `(` is 0, `[` is 1 and `{` is 2.
    Opener(u64),
    /// `)`, `]` or `}`.
    Closer,
    /// `,`.
    Comma,
    /// The end of a statement.
    Stop,
    /// Any other symbol.
    Symbol,
}

/// `(`.
pub const PAREN: u64 = 0;
/// `[`.
pub const BRACKET: u64 = 1;
/// `{`.
pub const BRACE: u64 = 2;

/// One token of a form's opening.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pattern {
    /// This token.
    Token(Token),
    /// Any one word, such as the name given to the request.
    AnyWord,
}

/// Where the key stands after a form's opening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// The whole next argument: `Get("max")`.
    Argument,
    /// The next argument, whose text ends in `=`: `strip_prefix("max=")`.
    Stem,
    /// An argument with this label in the group just opened.
    Labelled(u64),
    /// A member or an index of a record: `query.max`, `query["max"]`.
    Record,
}

/// A spelling that reads a parameter by its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    /// The tokens before the key.
    pub opening: Vec<Pattern>,
    /// Where the key stands.
    pub shape: Shape,
    /// Where the parameter is sent.
    pub location: u64,
    /// Whether the form annotates the variable declared after it.
    pub annotates: bool,
}

/// A lookup: the key it reads, and the names bound to its result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    /// The key.
    pub key: u64,
    /// The names.
    pub bound: Vec<u64>,
}

/// The tokens after `opening`, when it starts here.
fn after_opening<'a>(opening: &[Pattern], tokens: &'a [Token]) -> Option<&'a [Token]> {
    let (here, rest) = tokens.split_at_checked(opening.len())?;
    opening
        .iter()
        .zip(here)
        .all(|(pattern, token)| match pattern {
            Pattern::Token(expected) => expected == token,
            Pattern::AnyWord => matches!(token, Token::Word(_)),
        })
        .then_some(rest)
}

/// Whether an argument ends here.
fn argument_ends(rest: &[Token]) -> bool {
    matches!(rest.first(), Some(Token::Comma | Token::Closer))
}

/// The literal argument labelled `label` in the group that `tokens` is in.
fn labelled_key(label: u64, tokens: &[Token]) -> Option<u64> {
    let mut start = true;
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate() {
        match token {
            Token::Closer if depth == 0 => return None,
            Token::Closer => depth -= 1,
            Token::Opener(_) => depth += 1,
            Token::Comma if depth == 0 => {
                start = true;
                continue;
            }
            Token::Word(name) if start && depth == 0 && *name == label => {
                if let [Token::Binder(_), Token::Literal { text, .. }, rest @ ..] =
                    &tokens[at + 1..]
                    && argument_ends(rest)
                {
                    return Some(*text);
                }
            }
            _ => {}
        }
        start = false;
    }
    None
}

/// The key after a form's opening, when it is written there as a whole literal
/// or member. A member that is called, as in `query.toString()`, is a method.
#[must_use]
pub fn read_key(shape: Shape, rest: &[Token]) -> Option<u64> {
    match (shape, rest) {
        (Shape::Argument, [Token::Literal { text, .. }, rest @ ..]) if argument_ends(rest) => {
            Some(*text)
        }
        (Shape::Stem, [Token::Literal { stem, .. }, rest @ ..]) if argument_ends(rest) => *stem,
        (Shape::Labelled(label), rest) => labelled_key(label, rest),
        (Shape::Record, [Token::Scope, Token::Word(_), Token::Opener(PAREN), ..]) => None,
        (Shape::Record, [Token::Scope, Token::Word(text), ..])
        | (
            Shape::Record,
            [
                Token::Opener(BRACKET),
                Token::Literal { text, .. },
                Token::Closer,
                ..,
            ],
        ) => Some(*text),
        _ => None,
    }
}

/// The words of the declaration, outside nested groups, up to its type or
/// default.
fn declared(tokens: &[Token]) -> Vec<u64> {
    let mut words = Vec::new();
    let mut depth = 0usize;
    for token in tokens {
        match token {
            Token::Opener(_) => depth += 1,
            Token::Closer if depth > 0 => depth -= 1,
            Token::Closer | Token::Comma | Token::Stop | Token::Binder(_) if depth == 0 => break,
            Token::Word(text) if depth == 0 => words.push(*text),
            _ => {}
        }
    }
    words
}

/// The tokens after the closer of the current group.
fn after_group(tokens: &[Token]) -> &[Token] {
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate() {
        match token {
            Token::Opener(_) => depth += 1,
            Token::Closer if depth == 0 => return &tokens[at + 1..],
            Token::Closer => depth -= 1,
            _ => {}
        }
    }
    &[]
}

/// The names bound to what is being read, one list for each open group,
/// outermost first.
#[derive(Debug, Default)]
struct Scopes(Vec<Vec<u64>>);

impl Scopes {
    /// Read `token`, which `rest` follows. A comma or the end of a statement
    /// ends the bindings of its own group only: in
    /// `let limit = q.map(|v| { log(v); v.max })` the whole block is bound to
    /// `limit`. A name whose own value comes first, as in
    /// `limit = limit or q.max`, keeps that value, so it is not bound.
    fn step(&mut self, token: &Token, rest: &[Token]) {
        match token {
            Token::Opener(_) => self.0.push(Vec::new()),
            Token::Closer => {
                self.0.pop();
            }
            Token::Comma | Token::Stop => {
                if let Some(own) = self.0.last_mut() {
                    own.clear();
                }
            }
            Token::Binder(names) => {
                if self.0.is_empty() {
                    self.0.push(Vec::new());
                }
                if let Some(own) = self.0.last_mut() {
                    own.retain(|name| !names.contains(name));
                    let fresh = names
                        .iter()
                        .filter(|name| rest.first() != Some(&Token::Word(**name)));
                    own.splice(0..0, fresh.copied());
                }
            }
            _ => {}
        }
    }

    /// Every bound name, innermost group first.
    fn names(&self) -> Vec<u64> {
        self.0.iter().rev().flatten().copied().collect()
    }
}

/// Every lookup in one location, in source order.
#[must_use]
pub fn accesses(forms: &[Form], location: u64, tokens: &[Token]) -> Vec<Access> {
    let mut found = Vec::new();
    let mut scopes = Scopes::default();
    for (at, token) in tokens.iter().enumerate() {
        for form in forms.iter().filter(|form| form.location == location) {
            if let Some(rest) = after_opening(&form.opening, &tokens[at..])
                && let Some(key) = read_key(form.shape, rest)
            {
                found.push(Access {
                    key,
                    bound: if form.annotates {
                        declared(after_group(rest))
                    } else {
                        scopes.names()
                    },
                });
            }
        }
        scopes.step(token, &tokens[at + 1..]);
    }
    found
}

/// Whether `name` is a whole string argument or index somewhere in the span.
/// The location is not known, so a header read as `limit` also keeps a query
/// parameter of that name.
fn passed(name: u64, tokens: &[Token]) -> bool {
    tokens.windows(2).enumerate().any(|(at, pair)| {
        matches!(pair, [Token::Opener(_) | Token::Comma, Token::Literal { text, .. }] if *text == name)
            && argument_ends(&tokens[at + 2..])
    })
}

/// Whether the span anchors a parameter called `name` in `location`.
/// `identifier` is the answer of the older rule.
#[must_use]
pub fn anchors(
    forms: &[Form],
    location: u64,
    name: u64,
    identifier: bool,
    tokens: &[Token],
) -> bool {
    let found = accesses(forms, location, tokens);
    found.iter().any(|access| access.key == name)
        || (identifier
            && (!found.iter().any(|access| access.bound.contains(&name)) || passed(name, tokens)))
}

/// Whether the span is evidence for `name`: the older rule, given as `other`,
/// says so, or a call in `location` names it. A response header and the header
/// of an API key are anchored this way (issues #193 and #192).
#[must_use]
pub fn key_anchors(
    forms: &[Form],
    location: u64,
    name: u64,
    other: bool,
    tokens: &[Token],
) -> bool {
    other
        || accesses(forms, location, tokens)
            .iter()
            .any(|access| access.key == name)
}
