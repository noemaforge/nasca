use super::rules::{BlockRule, Hole, QuoteMode, RawStyle, Rules};

/// A heredoc's end marker, and whether blanks may precede it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Tag {
    pub(super) name: String,
    pub(super) indented: bool,
}

/// An open block comment or raw text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Block {
    Rule(BlockRule),
    /// Raw text with this closer.
    Raw(String),
}

impl Block {
    pub(super) fn closer(&self) -> &str {
        match self {
            Self::Rule(rule) => rule.closer,
            Self::Raw(closer) => closer,
        }
    }
}

/// Scanner state. `skip` counts characters still to consume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum State {
    Code,
    /// In a string that closes on this line, this many characters from here.
    Str(usize),
    Line,
    /// In a block comment, inside `depth` enclosing ones.
    Block {
        open: Block,
        depth: usize,
        skip: usize,
    },
    /// The tail of a closing delimiter.
    Closing(usize),
    /// In a literal of Blood that ends this many characters from here, the ends
    /// of lines included.
    Long(usize),
    Triple {
        quote: char,
        skip: usize,
    },
    /// In a string that spans lines.
    Text {
        quote: char,
        escapes: bool,
        skip: usize,
    },
    Section,
    Ended,
    /// In the bodies of the heredocs with these tags.
    Heredoc(Vec<Tag>),
}

pub(super) fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r')
}

pub(super) fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The first character of `text` and the rest.
pub(super) fn split_first(text: &str) -> Option<(char, &str)> {
    let mut chars = text.chars();
    let c = chars.next()?;
    Some((c, chars.as_str()))
}

/// The longest prefix of `text` whose characters satisfy `keep`.
pub(super) fn take_while(text: &str, keep: impl Fn(char) -> bool) -> &str {
    &text[..text.find(|c| !keep(c)).unwrap_or(text.len())]
}

/// Characters up to and including the `quote` that closes a string on this
/// line, honouring backslash escapes.
pub(super) fn string_close(quote: char, text: &str) -> Option<usize> {
    let mut chars = text.chars();
    let mut count = 0;
    while let Some(c) = chars.next() {
        count += 1;
        if c == '\\' && chars.next().is_some() {
            count += 1;
        } else if c == quote {
            return Some(count);
        }
    }
    None
}

/// The same for a verbatim string, where a doubled quote is a quote.
pub(super) fn verbatim_close(text: &str) -> Option<usize> {
    let mut chars = text.chars().peekable();
    let mut count = 0;
    while let Some(c) = chars.next() {
        count += 1;
        if c == '"' {
            if chars.next_if_eq(&'"').is_none() {
                return Some(count);
            }
            count += 1;
        }
    }
    None
}

/// The same for SQL, where some dialects escape with `\` and others do not. A
/// quote after a `\` closes the string when the quotes left on the line pair
/// up, as after `'\'` in `ESCAPE '\' AND x = 'y'`, but not in `'it\'s'`.
pub(super) fn sql_close(text: &str) -> Option<usize> {
    let plain = text.chars().position(|c| c == '\'')? + 1;
    let escaped = string_close('\'', text).unwrap_or(plain);
    // Count the quotes only when the two readings differ.
    let raw = escaped == plain || text.chars().skip(plain).filter(|c| *c == '\'').count() % 2 == 0;
    Some(if raw { plain } else { escaped })
}

/// Closing distance of a character literal: one character, or an escape of at
/// most ten characters after the backslash and its first character.
pub(super) fn char_close(quote: char, text: &str) -> Option<usize> {
    let mut chars = text.chars();
    let (first, second) = (chars.next()?, chars.next()?);
    if first == '\\' {
        return chars.take(10).position(|c| c == quote).map(|at| at + 3);
    }
    (first != quote && second == quote).then_some(2)
}

/// Characters after the prefix `c` that belong to a character literal. Only
/// those that could be misread matter.
pub(super) fn char_literal(rules: &Rules, c: char, rest: &str) -> Option<usize> {
    if rules.char_prefix != Some(c) {
        return None;
    }
    match split_first(rest)? {
        ('\\', more) if !more.is_empty() => Some(if c == '\\' { 1 } else { 2 }),
        ('"' | '\'', _) => Some(1),
        _ => None,
    }
}

/// What an interpolated string is inside of.
#[derive(Debug, Clone, Copy)]
pub(super) enum Frame {
    /// A string, and whether it has holes.
    Str(char, bool),
    /// A hole, inside this many brackets of its own.
    Hole(usize),
}

impl Hole {
    fn brackets(self) -> (char, char) {
        if self.opener.ends_with('(') {
            ('(', ')')
        } else {
            ('{', '}')
        }
    }

    /// Updates the frames, innermost last, for the character `c`, and returns
    /// how many characters to skip after it.
    fn step(self, rules: &Rules, frames: &mut Vec<Frame>, c: char, text: &str) -> usize {
        let rest = &text[c.len_utf8()..];
        let (open, close) = self.brackets();
        match frames.last_mut() {
            None => return 0,
            Some(Frame::Str(quote, holes)) => {
                if *holes && self.dollar && text.starts_with("{{") {
                    return 1;
                } else if *holes && text.starts_with(self.opener) {
                    frames.push(Frame::Hole(0));
                    return self.opener.len() - 1;
                } else if c == '\\' {
                    return 1;
                } else if c == *quote {
                    frames.pop();
                }
            }
            Some(Frame::Hole(depth)) => {
                if let Some(left) = char_literal(rules, c, rest) {
                    return left;
                } else if self.dollar && text.starts_with("$\"") {
                    frames.push(Frame::Str('"', true));
                    return 1;
                } else if c == '"' {
                    frames.push(Frame::Str('"', !self.dollar));
                } else if c == '\'' {
                    match rules.single {
                        QuoteMode::String => frames.push(Frame::Str('\'', self.single)),
                        QuoteMode::Character => return char_close('\'', rest).unwrap_or(0),
                        QuoteMode::None => {}
                    }
                } else if c == close {
                    match depth.checked_sub(1) {
                        Some(outer) => *depth = outer,
                        None => {
                            frames.pop();
                        }
                    }
                } else if c == open {
                    *depth += 1;
                }
            }
        }
        0
    }

    /// Characters of `text` after which every frame has closed.
    fn close(self, rules: &Rules, innermost: Frame, text: &str) -> Option<usize> {
        let mut frames = vec![innermost];
        let mut skip = 0;
        for (count, (at, c)) in text.char_indices().enumerate() {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            skip = self.step(rules, &mut frames, c, &text[at..]);
            if frames.is_empty() {
                return Some(count + 1);
            }
        }
        None
    }
}

/// The hole that strings closed by `quote` have.
pub(super) fn hole_of(rules: &Rules, quote: char) -> Option<Hole> {
    rules
        .hole
        .filter(|hole| !hole.dollar && (quote != '\'' || hole.single))
}

/// Closing distance of an ordinary string. When its holes do not close on the
/// line it is read without them.
pub(super) fn quoted_close(
    rules: &Rules,
    hole: Option<Hole>,
    quote: char,
    text: &str,
) -> Option<usize> {
    hole.and_then(|hole| hole.close(rules, Frame::Str(quote, true), text))
        .or_else(|| string_close(quote, text))
}

/// Length of the hole at the start of `text`, when it closes on this line.
pub(super) fn hole_length(rules: &Rules, quote: char, text: &str) -> Option<usize> {
    let hole = hole_of(rules, quote)?;
    let body = text.strip_prefix(hole.opener)?;
    Some(hole.opener.len() + hole.close(rules, Frame::Hole(0), body)?)
}

/// Distance to the closing quote when `c` opens a string on this line.
pub(super) fn opens_string(rules: &Rules, c: char, rest: &str) -> Option<usize> {
    match c {
        '"' => quoted_close(rules, hole_of(rules, '"'), '"', rest),
        '\'' => match rules.single {
            QuoteMode::String if rules.raw_close => sql_close(rest),
            QuoteMode::String => quoted_close(rules, hole_of(rules, '\''), '\'', rest),
            QuoteMode::Character => char_close('\'', rest),
            QuoteMode::None => None,
        },
        '`' if rules.rune => char_close('`', rest),
        '$' => {
            let hole = rules.hole.filter(|hole| hole.dollar)?;
            let body = rest.strip_prefix('"')?;
            if body.starts_with("\"\"") {
                return None;
            }
            quoted_close(rules, Some(hole), '"', body).map(|left| left + 1)
        }
        _ => None,
    }
}

/// How many bytes the first `count` characters of `text` have.
pub(super) fn bytes(text: &str, count: usize) -> usize {
    text.chars().take(count).map(char::len_utf8).sum()
}

/// Length of the exception at the start of `text`.
pub(super) fn exception_len(rules: &Rules, text: &str) -> Option<usize> {
    rules
        .exceptions
        .iter()
        .find(|exception| text.starts_with(**exception))
        .map(|exception| exception.len())
}

pub(super) fn has_marker(rules: &Rules, text: &str) -> bool {
    exception_len(rules, text).is_none()
        && rules
            .line_markers
            .iter()
            .any(|marker| text.starts_with(marker))
}

/// The closer of a long bracket at the start of `text`, and the length of its
/// opener.
pub(super) fn long_bracket(text: &str) -> Option<(String, usize)> {
    let level = take_while(text.strip_prefix('[')?, |c| c == '=').len();
    text[1 + level..]
        .starts_with('[')
        .then(|| (format!("]{}]", "=".repeat(level)), level + 2))
}

/// The closing delimiter of a raw text that opens at the start of `text`, and
/// the length of its opener.
pub(super) fn opens_raw(style: RawStyle, text: &str) -> Option<(String, usize)> {
    match style {
        RawStyle::None => None,
        RawStyle::Long(marker) => match text.strip_prefix(marker) {
            Some(rest) => long_bracket(rest).map(|(closer, len)| (closer, marker.len() + len)),
            None => long_bracket(text),
        },
        RawStyle::Pipe => {
            let rest = text.strip_prefix('{')?;
            let id = take_while(rest, |c| c.is_ascii_lowercase() || c == '_');
            rest[id.len()..]
                .starts_with('|')
                .then(|| (format!("|{id}}}"), id.len() + 2))
        }
        RawStyle::Paren => {
            let rest = text.strip_prefix(['R', 'r'])?.strip_prefix('"')?;
            let id = take_while(rest, |c| is_name(c) || c == '-');
            rest[id.len()..]
                .starts_with('(')
                .then(|| (format!("){id}\""), id.len() + 3))
        }
        RawStyle::Hash => {
            let hashes = take_while(text, |c| c == '#');
            let rest = &text[hashes.len()..];
            let quotes = if rest.starts_with("\"\"\"") {
                "\"\"\""
            } else {
                "\""
            };
            (!hashes.is_empty() && rest.starts_with(quotes))
                .then(|| (format!("{quotes}{hashes}"), hashes.len() + quotes.len()))
        }
        RawStyle::Quotes => {
            let quotes = take_while(text, |c| c == '"');
            (quotes.len() >= 3).then(|| (quotes.to_owned(), quotes.len()))
        }
    }
}

/// The body of a verbatim string and the length of its prefix.
pub(super) fn verbatim_body<'t>(rules: &Rules, text: &'t str) -> Option<(usize, &'t str)> {
    if !rules.verbatim {
        return None;
    }
    ["@\"", "@$\""]
        .into_iter()
        .find_map(|prefix| Some((prefix.len(), text.strip_prefix(prefix)?)))
}

/// The closer of a sigil, and the length of its name and opening delimiter,
/// after its `~`.
pub(super) fn opens_sigil(rules: &Rules, c: char, rest: &str) -> Option<(char, usize)> {
    let name = take_while(rest, |c| c.is_ascii_alphabetic()).len();
    if !rules.sigils || c != '~' || name == 0 {
        return None;
    }
    let closer = match rest[name..].chars().next()? {
        '/' => '/',
        '|' => '|',
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        _ => return None,
    };
    Some((closer, name + 1))
}

/// Tail of a delimiter of which `skip` characters remain.
pub(super) fn tail(skip: usize) -> State {
    if skip == 0 {
        State::Code
    } else {
        State::Closing(skip)
    }
}

pub(super) fn long_next(left: usize) -> State {
    if left == 0 {
        State::Code
    } else {
        State::Long(left)
    }
}

pub(super) fn str_next(left: usize) -> State {
    if left == 0 {
        State::Code
    } else {
        State::Str(left)
    }
}

/// Characters to skip after `c` in a block comment that holds tokens.
pub(super) fn block_token(rules: &Rules, text: &str) -> Option<usize> {
    if !rules.tokens_in_blocks {
        return None;
    }
    if let Some(len) = exception_len(rules, text) {
        return Some(len - 1);
    }
    match split_first(text)? {
        ('"', rest) => string_close('"', rest),
        ('\'', rest) => char_close('\'', rest),
        _ => None,
    }
}
