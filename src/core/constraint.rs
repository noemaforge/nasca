//! The allowed values and bounds of a schema (issues #159 and #164).
//!
//! Mirrors `formal/NascaProofs/Constraint.lean`: what shows that a value is
//! allowed or that a bound is kept, and what stays when a citation fails.
//! [`crate::core::value_source`] turns source into these tokens, as the model's
//! comment asks.

/// A token of the comment-stripped span. Equal texts have equal ids, and so have
/// equal numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    /// A whole string literal.
    Literal(u64),
    /// A number with its sign.
    Number(u64),
    /// The declaration of an enum member, with the texts that the code can send
    /// for it.
    Member(Vec<u64>),
    /// A name that is given a number, or a callee that takes one.
    Label(u64),
    /// The next member has a wire name of its own.
    Renamed,
    /// `=` or `:` between a name and its value.
    Assign,
    /// `(`.
    Opener,
    /// Anything else.
    Symbol,
}

/// An allowed value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    /// A text.
    Text(u64),
    /// A number.
    Number(u64),
}

/// Whether the code after a member gives it a value of its own.
fn given(after: &[Token]) -> bool {
    matches!(
        after,
        [Token::Assign, Token::Literal(_) | Token::Number(_), ..]
    )
}

/// Whether a member that is sent as `text` stands for that value.
fn stands(text: u64, tokens: &[Token]) -> bool {
    tokens.iter().enumerate().any(|(at, token)| match token {
        Token::Member(texts) => {
            let renamed = at > 0 && tokens[at - 1] == Token::Renamed;
            !renamed && texts.contains(&text) && !given(&tokens[at + 1..])
        }
        _ => false,
    })
}

/// Whether the span shows that `value` is allowed.
#[must_use]
pub fn value_anchors(value: Value, tokens: &[Token]) -> bool {
    match value {
        Value::Number(value) => tokens.contains(&Token::Number(value)),
        Value::Text(text) => tokens.contains(&Token::Literal(text)) || stands(text, tokens),
    }
}

/// Whether the span shows `value` where it can be the bound `keyword`.
/// `meanings` gives the bounds that a label can mean, or `None` for a label that
/// is not known, which can mean any of them.
pub fn bound_anchors<'a>(
    meanings: impl Fn(u64) -> Option<&'a [u64]>,
    keyword: u64,
    value: u64,
    tokens: &[Token],
) -> bool {
    let mut label = None;
    let mut at = 0;
    while at < tokens.len() {
        match &tokens[at..] {
            [Token::Label(name), Token::Assign | Token::Opener, ..] => {
                label = Some(*name);
                at += 2;
            }
            [token, ..] => {
                let label = label.take();
                let allows = || {
                    label
                        .and_then(&meanings)
                        .is_none_or(|keywords| keywords.contains(&keyword))
                };
                if *token == Token::Number(value) && allows() {
                    return true;
                }
                at += 1;
            }
            [] => break,
        }
    }
    false
}

/// The allowed values that stay, given whether each was verified: all of them or
/// none, since a shorter `enum` would refuse what the service accepts.
#[must_use]
pub fn kept_values<T: Clone>(values: &[(T, bool)]) -> Vec<T> {
    if values.iter().all(|(_, verified)| *verified) {
        values.iter().map(|(value, _)| value.clone()).collect()
    } else {
        Vec::new()
    }
}

/// The bounds that stay.
#[must_use]
pub fn kept_bounds<T: Clone>(bounds: &[(T, bool)]) -> Vec<T> {
    bounds
        .iter()
        .filter(|(_, verified)| *verified)
        .map(|(bound, _)| bound.clone())
        .collect()
}

/// The `enum` that is written; `None` is `null`, which JSON Schema applies `enum`
/// to as well. An empty one is left out.
#[must_use]
pub fn written<T: Clone>(nullable: bool, values: &[T]) -> Vec<Option<T>> {
    let null = (nullable && !values.is_empty()).then_some(None);
    values.iter().cloned().map(Some).chain(null).collect()
}
