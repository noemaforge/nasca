use std::collections::HashMap;

use super::lexemes::{
    Tag, bytes, char_close, hole_of, is_blank, is_name, opens_string, quoted_close, split_first,
    string_close, take_while, verbatim_close,
};
use super::rules::{Family, Heredocs, QuoteMode, Sections, rules_of};

/// What a literal of Blood is inside of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Piece {
    /// `"..."`.
    Str,
    /// `"""`, which closes at the last three quotes of a run.
    Triple,
    /// `${...}`, inside this many brackets of its own.
    Hole(usize),
}

/// Reads the string literals of Blood in a text:
///
/// - `"..."` and `"""` have escapes, `$$` for a dollar, and expressions `${...}`
///   that may hold any other literal;
/// - `r"..."` and `r#"..."#` have none of them;
/// - `b"..."` has escapes only.
///
/// All of them may span lines. A letter is a prefix only at the start of a name:
/// `tr"..."` calls `tr.begin` with an ordinary string.
pub(super) struct Literals<'t> {
    pub(super) text: &'t str,
    /// Where the strings that were met end, by the place after their opening
    /// quotes. Without it, text full of unclosed strings takes quadratic time.
    ends: HashMap<(usize, bool), Option<usize>>,
    /// The first place that has no closing quote with this many `#` ahead.
    unclosed: HashMap<usize, usize>,
}

impl<'t> Literals<'t> {
    pub(super) fn new(text: &'t str) -> Self {
        Self {
            text,
            ends: HashMap::new(),
            unclosed: HashMap::new(),
        }
    }

    /// The end of the `r"..."`, `r#"..."#` or `b"..."` that starts at `at`, and
    /// whether it has a `#`.
    fn prefixed(&mut self, at: usize) -> Option<(usize, bool)> {
        let (prefix, rest) = split_first(&self.text[at..])?;
        if !matches!(prefix, 'r' | 'b') || self.text[..at].ends_with(is_name) {
            return None;
        }
        if prefix == 'b' {
            let body = rest.strip_prefix('"')?;
            let left = string_close('"', body)?;
            return Some((at + 2 + bytes(body, left), false));
        }
        let hashes = take_while(rest, |c| c == '#').len();
        let start = at + 1 + hashes + 1;
        if !rest[hashes..].starts_with('"')
            || self
                .unclosed
                .get(&hashes)
                .is_some_and(|from| *from <= start)
        {
            return None;
        }
        let closer = format!("\"{}", "#".repeat(hashes));
        let Some(len) = self.text[start..].find(&closer) else {
            self.unclosed.insert(hashes, start);
            return None;
        };
        Some((start + len + closer.len(), hashes > 0))
    }

    /// The end of the string whose text starts at `start`, after its opening
    /// quotes.
    fn quoted(&mut self, triple: bool, start: usize) -> Option<usize> {
        if let Some(end) = self.ends.get(&(start, triple)) {
            return *end;
        }
        let open = |triple| if triple { Piece::Triple } else { Piece::Str };
        let mut pieces = vec![(open(triple), start)];
        let mut at = start;
        let end = loop {
            let Some((piece, opened)) = pieces.last_mut() else {
                break Some(at);
            };
            let Some((c, rest)) = split_first(&self.text[at..]) else {
                break None;
            };
            let next = at + c.len_utf8();
            let closes = match piece {
                Piece::Str => (c == '"').then_some(next),
                Piece::Triple => {
                    (c == '"' && rest.starts_with("\"\"") && !rest[2..].starts_with('"'))
                        .then_some(next + 2)
                }
                Piece::Hole(depth) => {
                    if let Some((end, _)) = self.prefixed(at) {
                        at = end;
                        continue;
                    }
                    at = next;
                    match c {
                        '"' => {
                            let triple = rest.starts_with("\"\"");
                            at += if triple { 2 } else { 0 };
                            match self.ends.get(&(at, triple)) {
                                Some(Some(end)) => at = *end,
                                Some(None) => break None,
                                None => pieces.push((open(triple), at)),
                            }
                        }
                        '\'' => at += bytes(rest, char_close('\'', rest).unwrap_or(0)),
                        '{' => *depth += 1,
                        '}' if *depth > 0 => *depth -= 1,
                        '}' => {
                            pieces.pop();
                        }
                        _ => {}
                    }
                    continue;
                }
            };
            if let Some(end) = closes {
                self.ends
                    .insert((*opened, *piece == Piece::Triple), Some(end));
                pieces.pop();
                at = end;
                continue;
            }
            at = next;
            if c == '\\' || (c == '$' && rest.starts_with(['$', '{'])) {
                if c == '$' && rest.starts_with('{') {
                    pieces.push((Piece::Hole(0), next));
                }
                at += bytes(rest, 1);
            }
        };
        if end.is_none() {
            for (piece, opened) in pieces {
                if !matches!(piece, Piece::Hole(_)) {
                    self.ends.insert((opened, piece == Piece::Triple), None);
                }
            }
        }
        end
    }

    /// The end of the literal that starts at `at`, and whether its text is blank
    /// even when it ends on its line.
    pub(super) fn at(&mut self, at: usize) -> Option<(usize, bool)> {
        let text = &self.text[at..];
        if !text.starts_with('"') {
            return self.prefixed(at);
        }
        if text.starts_with("\"\"\"")
            && let Some(end) = self.quoted(true, at + 3)
        {
            return Some((end, true));
        }
        Some((self.quoted(false, at + 1)?, false))
    }
}

/// `word` starts the line and is not followed by a character that satisfies
/// `more`.
pub(super) fn starts_line(word: &str, more: fn(char) -> bool, line: &str) -> bool {
    line.strip_prefix(word)
        .is_some_and(|rest| !rest.starts_with(more))
}

pub(super) fn not_blank(c: char) -> bool {
    !is_blank(c)
}

pub(super) fn is_letter(c: char) -> bool {
    c.is_ascii_alphabetic()
}

pub(super) fn opens_section(sections: Sections, line: &str) -> bool {
    match sections {
        Sections::None => false,
        Sections::Ruby => starts_line("=begin", not_blank, line),
        Sections::Perl => line
            .strip_prefix('=')
            .is_some_and(|rest| rest.starts_with(is_letter)),
    }
}

pub(super) fn closes_section(sections: Sections, line: &str) -> bool {
    match sections {
        Sections::None => true,
        Sections::Ruby => starts_line("=end", not_blank, line),
        Sections::Perl => starts_line("=cut", is_letter, line),
    }
}

/// The rest of the file is data.
pub(super) fn ends_code(sections: Sections, line: &str) -> bool {
    match sections {
        Sections::None => false,
        Sections::Ruby => starts_line("__END__", not_blank, line),
        Sections::Perl => {
            starts_line("__END__", is_name, line) || starts_line("__DATA__", is_name, line)
        }
    }
}

pub(super) fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'' | '`')
}

/// The name at the start of `text`.
pub(super) fn bare_tag(text: &str) -> Option<&str> {
    let name = take_while(text, is_name);
    name.starts_with(|c: char| !c.is_ascii_digit())
        .then_some(name)
}

/// A heredoc tag: a name, or any text in quotes.
pub(super) fn tag_name(text: &str) -> Option<&str> {
    let (quote, rest) = split_first(text)?;
    if !is_quote(quote) {
        return bare_tag(text);
    }
    let (name, _) = rest.split_once(quote)?;
    (!name.is_empty() && !name.ends_with(is_blank)).then_some(name)
}

/// The tag of a heredoc that starts at `text`.
pub(super) fn heredoc_tag(heredocs: Heredocs, text: &str) -> Option<Tag> {
    let (name, indented) = match heredocs {
        Heredocs::None => return None,
        Heredocs::Php => {
            let rest = text.strip_prefix("<<<")?.trim_start_matches(is_blank);
            (bare_tag(rest.strip_prefix(is_quote).unwrap_or(rest))?, true)
        }
        Heredocs::Ruby => {
            let rest = text.strip_prefix("<<")?;
            match rest.strip_prefix(['~', '-']) {
                Some(rest) => (tag_name(rest)?, true),
                None => (tag_name(rest)?, false),
            }
        }
        Heredocs::Perl => {
            let rest = text.strip_prefix("<<")?;
            let indented = rest.starts_with('~');
            let rest = rest.strip_prefix('~').unwrap_or(rest);
            let quoted = rest.trim_start_matches(is_blank);
            let tag = if quoted.starts_with(is_quote) {
                quoted
            } else {
                rest
            };
            (tag_name(tag)?, indented)
        }
    };
    let name = name.to_owned();
    Some(Tag { name, indented })
}

/// The text that a line can close a heredoc with, by [`Tag::indented`].
pub(super) fn closing_name(heredocs: Heredocs, indented: bool, line: &str) -> &str {
    let line = if indented {
        line.trim_start_matches(is_blank)
    } else {
        line
    };
    match heredocs {
        Heredocs::Php => take_while(line, is_name),
        _ => line.trim_end_matches(is_blank),
    }
}

/// One string literal in scanned text, as byte offsets of its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// First byte after the opening quote.
    pub content_start: usize,
    /// The closing quote, or the end of the line when it never closes.
    pub content_end: usize,
    /// The quote byte.
    pub quote: u8,
}

/// The string literal that opens at byte `at` of `text`, if any. An
/// unterminated string runs to the end of its line, so its text never counts
/// as code; an apostrophe that is not a string or character literal opens
/// nothing. An interpolated string is one literal, its expressions included.
#[must_use]
pub fn string_span_at(family: Family, text: &str, at: usize) -> Option<Span> {
    span_at(family, text, at, &mut None)
}

/// `literals` are those met on the line of the last call, for the next one.
pub(super) fn span_at<'t>(
    family: Family,
    text: &'t str,
    at: usize,
    literals: &mut Option<Literals<'t>>,
) -> Option<Span> {
    let quote = *text.as_bytes().get(at)?;
    if !matches!(quote, b'"' | b'\'' | b'`') {
        return None;
    }
    let rules = rules_of(family);
    // `?"`, `$"` and `\\"` are character literals.
    let before = |back: usize| Some(char::from(text.as_bytes()[at.checked_sub(back)?]));
    if rules.char_prefix.is_some()
        && before(1) == rules.char_prefix
        && before(2) != rules.char_prefix
    {
        return None;
    }
    let content_start = at + 1;
    let line = text[content_start..].split('\n').next().unwrap_or_default();
    let verbatim = before(1) == Some('@') || (before(1) == Some('$') && before(2) == Some('@'));
    if rules.literals && quote == b'"' {
        let prefixed = matches!(before(1), Some('r' | 'b')) && !before(2).is_some_and(is_name);
        let text = &text[..content_start + line.len()];
        let literals = match literals {
            Some(met) if met.text.len() == text.len() => met,
            _ => literals.insert(Literals::new(text)),
        };
        if let Some((end, false)) = literals.at(at - usize::from(prefixed)) {
            return Some(Span {
                content_start,
                content_end: end - 1,
                quote,
            });
        }
    }
    let close = if quote == b'"' && rules.verbatim && verbatim {
        verbatim_close(line)
    } else if quote == b'"' && before(1) == Some('$') {
        let hole = rules.hole.filter(|hole| hole.dollar);
        quoted_close(&rules, hole.or(hole_of(&rules, '"')), '"', line)
    } else {
        opens_string(&rules, char::from(quote), line)
    };
    let is_string = quote == b'"' || (quote == b'\'' && rules.single == QuoteMode::String);
    if close.is_none() && !is_string {
        return None;
    }
    let content_end = close.map_or(text[content_start..].len().min(line.len()), |close| {
        line.char_indices()
            .nth(close - 1)
            .map_or(line.len(), |(at, _)| at)
    });
    Some(Span {
        content_start,
        content_end: content_start + content_end,
        quote,
    })
}

/// Every string literal in already scanned `text`.
#[must_use]
pub fn string_spans(family: Family, text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut literals = None;
    let mut at = 0;
    while at < text.len() {
        if let Some(span) = span_at(family, text, at, &mut literals) {
            spans.push(span);
            at = span.content_end + 1;
        } else {
            at += 1;
        }
    }
    spans
}
