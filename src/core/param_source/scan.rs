use crate::core::param_key::{BRACE, BRACKET, PAREN};
use crate::core::route_anchor::LiteralSpan;

use super::records::{
    BLOOD_ANNOTATIONS, BLOOD_BINDINGS, BLOOD_READERS, Raw, Record, Syntax, WRITTEN_OUT, records,
};

/// Operators that are one symbol, longest first. `->` and `?->` are the scope
/// of PHP.
pub(super) const OPERATORS: [&str; 35] = [
    "<<=", ">>=", "===", "!==", "<=>", "**=", "||=", "&&=", "??=", "//=", "...", "==", "!=", "<=",
    ">=", "=>", "=~", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", ".=", "->", "<-", "||", "&&",
    "??", "..", "?:", "!!", "@=",
];

pub(super) fn is_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// How far a type or a pattern is read ahead, so that text full of openers
/// takes linear time.
pub(super) const LOOKAHEAD: usize = 512;

/// The end of the generic arguments that open at `at`, if that is what `<` is.
pub(super) fn generic_end(text: &str, at: usize) -> Option<usize> {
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

pub(super) fn scan<'a>(syntax: Syntax, text: &'a str, literals: &[LiteralSpan]) -> Vec<Raw<'a>> {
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
pub(super) fn conditional(syntax: Syntax, after: &str) -> bool {
    syntax.has_conditional()
        && after
            .trim_start()
            .starts_with(|c| !matches!(c, ':' | '>' | ',' | ')' | '=' | ';' | ']'))
}

/// Whether `[` opens an attribute: `#[...]`, or C#'s `[...]` where no value or
/// type can stand before it.
pub(super) fn opens_attribute(syntax: Syntax, before: &str, tokens: &[Raw<'_>]) -> bool {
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

/// Whether `tokens` start with a record's opening; its length.
pub(super) fn opens(opening: &str, tokens: &[Raw<'_>]) -> Option<usize> {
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
pub(super) fn value_ends(rest: &[Raw<'_>]) -> bool {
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
pub(super) fn whole_record(syntax: Syntax, tokens: &[Raw<'_>]) -> Option<(&'static Record, usize)> {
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
pub(super) fn write_out_destructuring<'a>(syntax: Syntax, tokens: Vec<Raw<'a>>) -> Vec<Raw<'a>> {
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
pub(super) fn skip_newlines(tokens: &[Raw<'_>], mut at: usize) -> usize {
    while tokens.get(at) == Some(&Raw::Newline) {
        at += 1;
    }
    at
}

/// Where argument number `index` starts in the group that opens before `start`,
/// if there is one near.
pub(super) fn argument(tokens: &[Raw<'_>], start: usize, index: usize) -> Option<usize> {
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
pub(super) fn write_out_blood(mut tokens: Vec<Raw<'_>>) -> Vec<Raw<'_>> {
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
pub(super) fn put_key_first(tokens: &mut [Raw<'_>], at: usize) {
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
    // The key is the last argument: a string literal, or a single/scoped
    // identifier (resolved through constant/default bindings in #211/#232).
    let key_end = match tokens.get(key) {
        Some(Raw::Literal(_)) => key,
        Some(Raw::Word(_)) => {
            let mut cur = key;
            loop {
                let dot = skip_newlines(tokens, cur + 1);
                if tokens.get(dot) == Some(&Raw::Scope) {
                    let next = skip_newlines(tokens, dot + 1);
                    if matches!(tokens.get(next), Some(Raw::Word(_))) {
                        cur = next;
                        continue;
                    }
                }
                break cur;
            }
        }
        _ => return,
    };
    let mut end = skip_newlines(tokens, key_end + 1);
    if tokens.get(end) == Some(&Raw::Comma) {
        end = skip_newlines(tokens, end + 1);
    }
    if tokens.get(end) != Some(&Raw::Closer(PAREN)) {
        return;
    }
    let key_len = key_end + 1 - key;
    if key <= start {
        return;
    }
    // `a, b, "max"` becomes `"max", a, b`, and `a, b, c.k` becomes `c.k, a, b`,
    // keeping any newlines before the last comma in place.
    let arguments = &mut tokens[start..=key_end];
    arguments.rotate_right(key_len);
    if let Some(comma) = arguments.iter().rposition(|token| *token == Raw::Comma)
        && comma >= key_len
    {
        arguments[key_len..=comma].rotate_right(1);
    }
    tokens[at] = Raw::Word(WRITTEN_OUT);
}

/// The bindings of an attribute, one statement for each, and its length.
pub(super) fn binding_written_out<'a>(tokens: &[Raw<'a>]) -> Option<(Vec<Raw<'a>>, usize)> {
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
pub(super) fn annotation_end(tokens: &[Raw<'_>]) -> Option<usize> {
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
pub(super) fn read<'a>(syntax: Syntax, text: &'a str, literals: &[LiteralSpan]) -> Vec<Raw<'a>> {
    let tokens = scan(syntax, text, literals);
    match syntax {
        Syntax::Blood => write_out_blood(tokens),
        _ => write_out_destructuring(syntax, tokens),
    }
}

pub(super) fn written_out<'a>(syntax: Syntax, tokens: &[Raw<'a>]) -> Option<(Vec<Raw<'a>>, usize)> {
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
pub(super) fn entry_names<'a>(entry: &[Raw<'a>]) -> Option<Option<(Raw<'a>, &'a str)>> {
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
