use crate::core::route_anchor::LiteralSpan;

use super::anchors::{Language, changes_matches};

/// How many tokens a declaration is read in each direction, so that long spans
/// take linear time.
pub(super) const LOOKAHEAD: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Raw<'a> {
    Word(&'a str),
    /// A string literal with its escapes resolved.
    Text(String),
    /// A Go struct tag.
    Tag(&'a str),
    /// A [`canonical_number`].
    Number(String),
    /// An operator, a bracket or a separator.
    Symbol(&'a str),
    Newline,
}

impl Raw<'_> {
    pub(super) fn is(&self, symbol: &str) -> bool {
        matches!(self, Raw::Symbol(own) if *own == symbol)
    }

    pub(super) fn is_word(&self, word: &str) -> bool {
        matches!(self, Raw::Word(own) if *own == word)
    }

    /// `=`, `:`, `:=`.
    pub(super) fn assigns(&self) -> bool {
        self.is("=") || self.is(":") || self.is(":=")
    }
}

/// Longest first.
pub(super) const OPERATORS: [&str; 41] = [
    "<<=", ">>=", "===", "!==", "<=>", "**=", "||=", "&&=", "??=", "//=", "...", "..=", "..<",
    "?->", "==", "!=", "<=", ">=", "=>", "=~", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    ".=", ":=", "::", "->", "<-", "||", "&&", "??", "..", "?:", "?.", "!!", "**",
];

pub(super) fn is_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// One spelling for every way to write a number: its sign, its digits without
/// zeros at either end, and the power of ten.
pub(super) fn canonical_number(text: &str) -> Option<String> {
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text.strip_prefix('+').unwrap_or(text)),
    };
    let text = text.replace('_', "");
    let digits = text.strip_prefix('.').unwrap_or(&text);
    if !digits.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let radix = [("0x", 16), ("0o", 8), ("0b", 2)]
        .into_iter()
        .find_map(|(prefix, radix)| Some((lower.strip_prefix(prefix)?, radix)));
    let (digits, exponent) = if let Some((rest, radix)) = radix {
        let rest = rest.trim_end_matches(['l', 'n', 'u']);
        (u128::from_str_radix(rest, radix).ok()?.to_string(), 0)
    } else {
        let end = number_end(&lower);
        if !is_number_suffix(&lower[end..]) {
            return None;
        }
        let (mantissa, exponent) = match lower[..end].split_once('e') {
            Some((mantissa, exponent)) => (mantissa, exponent.parse::<i64>().ok()?),
            None => (&lower[..end], 0),
        };
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let exponent = exponent.checked_sub(i64::try_from(fraction.len()).ok()?)?;
        (format!("{whole}{fraction}"), exponent)
    };
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some("0".to_owned());
    }
    let short = digits.trim_end_matches('0');
    let exponent = exponent.checked_add(i64::try_from(digits.len() - short.len()).ok()?)?;
    Some(format!("{sign}{short}e{exponent}"))
}

/// The end of `12`, `1.5` or `1e-3` at the start of a lower-case text.
pub(super) fn number_end(text: &str) -> usize {
    let digits = |from: usize| {
        from + text[from..]
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len() - from)
    };
    let mut end = digits(0);
    if text[end..].starts_with('.') {
        end = digits(end + 1);
    }
    if text[end..].starts_with('e') {
        let sign = usize::from(text[end + 1..].starts_with(['+', '-']));
        let after = digits(end + 1 + sign);
        if after > end + 1 + sign {
            end = after;
        }
    }
    end
}

pub(super) fn is_number_suffix(suffix: &str) -> bool {
    matches!(
        suffix,
        "" | "l"
            | "n"
            | "f"
            | "d"
            | "m"
            | "u"
            | "ul"
            | "lu"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f32"
            | "f64"
    )
}

/// The text of a literal, or `None` for one that is filled in at run time.
pub(super) fn literal_text(language: Language, text: &str, literal: LiteralSpan) -> Option<String> {
    let content = &text[literal.content_start..literal.content_end];
    let quote = text[literal.start..].chars().next().unwrap_or('"');
    // `r"..."`, `r#"..."#`, `f"..."`, `@"..."`, `$"..."`
    let before = text[..literal.start].trim_end_matches('#');
    let marks = before.trim_end_matches(['@', '$']);
    let marks = &before[marks.len()..];
    let word = &before[before.trim_end_matches(is_name).len()..];
    let word = word.to_ascii_lowercase();
    let prefixed = |letter: char| word.len() <= 2 && word.contains(letter);
    let triple = literal.content_start - literal.start == 3;

    if language == Language::JavaScript && quote == '/' {
        let (own, flags) = content.rsplit_once('/').unwrap_or((content, ""));
        let after = &text[literal.end..];
        let after = &after[..after.find(|c| !is_name(c)).unwrap_or(after.len())];
        return (!changes_matches(flags) && !changes_matches(after)).then(|| own.to_owned());
    }
    let filled = |opener: &str| {
        content.match_indices(opener).any(|(at, _)| {
            let slashes = content[..at].len() - content[..at].trim_end_matches('\\').len();
            slashes.is_multiple_of(2)
        })
    };
    let variable = || {
        content.match_indices('$').any(|(at, _)| {
            !content[..at].ends_with('\\')
                && content[at + 1..].starts_with(|c: char| c.is_alphabetic() || "_{".contains(c))
        })
    };
    let run_time = match language {
        Language::JavaScript => quote == '`' && filled("${"),
        Language::Python => prefixed('f') && content.contains('{'),
        Language::Csharp => marks.contains('$') && content.contains('{'),
        Language::Kotlin => quote == '"' && variable(),
        Language::Php => quote == '"' && variable(),
        Language::Ruby => quote != '\'' && filled("#{"),
        Language::Swift => content.contains("\\("),
        _ => false,
    };
    if run_time {
        return None;
    }
    let raw = match language {
        Language::Rust | Language::Python => prefixed('r'),
        Language::Go => quote == '`',
        Language::Csharp => marks.contains('@') || triple,
        Language::Kotlin => triple,
        Language::Swift => text[..literal.start].ends_with('#'),
        _ => false,
    };
    if raw {
        return Some(if marks.contains('@') {
            content.replace("\"\"", "\"")
        } else {
            content.to_owned()
        });
    }
    let plain = quote == '\'' && matches!(language, Language::Php | Language::Ruby);
    Some(unescaped(language, content, plain))
}

/// The text of a Python literal with this `prefix`, or `None` where an escape is
/// not one that is resolved here.
#[must_use]
pub fn python_text(prefix: &str, content: &str) -> Option<String> {
    let prefix = prefix.to_ascii_lowercase();
    if prefix.contains(['b', 'f', 't']) {
        return None;
    }
    if prefix.contains('r') {
        return Some(content.to_owned());
    }
    let mut chars = content.chars();
    while let Some(c) = chars.next() {
        if c == '\\' && matches!(chars.next(), Some('N' | 'a' | '\n' | '\r' | '0'..='7')) {
            return None;
        }
    }
    Some(unescaped(Language::Python, content, false))
}

/// Resolve escapes. One that is not known stays as it is, as in Python's
/// `"\d"`; JavaScript, Ruby and Swift leave out its backslash. In a `plain`
/// literal only the quote and the backslash have one.
pub(super) fn unescaped(language: Language, content: &str, plain: bool) -> String {
    let kept = plain
        || !matches!(
            language,
            Language::JavaScript | Language::Ruby | Language::Swift
        );
    let mut out = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let Some(c) = rest.chars().next() else {
            out.push('\\');
            break;
        };
        let after = &rest[c.len_utf8()..];
        let simple = match c {
            '\\' | '\'' => Some(c),
            _ if plain => None,
            '"' | '`' | '/' | '$' | '#' => Some(c),
            'n' => Some('\n'),
            't' => Some('\t'),
            'r' => Some('\r'),
            'b' => Some('\u{8}'),
            'f' => Some('\u{c}'),
            'v' => Some('\u{b}'),
            '0' if !after.starts_with(|c: char| c.is_ascii_digit()) => Some('\0'),
            _ => None,
        };
        if let Some(simple) = simple {
            out.push(simple);
            rest = after;
            continue;
        }
        let code = match c {
            _ if plain => None,
            'u' if after.starts_with('{') => after
                .find('}')
                .map(|end| (&after[1..end], &after[end + 1..])),
            'x' => after.get(..2).map(|code| (code, &after[2..])),
            'u' => after.get(..4).map(|code| (code, &after[4..])),
            'U' => after.get(..8).map(|code| (code, &after[8..])),
            _ => None,
        };
        let code = code.and_then(|(code, after)| {
            let c = char::from_u32(u32::from_str_radix(code, 16).ok()?)?;
            Some((c, after))
        });
        if let Some((c, after)) = code {
            out.push(c);
            rest = after;
        } else {
            if kept {
                out.push('\\');
            }
            out.push(c);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Words that are no value, so that a `-` after them is a sign.
pub(super) const KEYWORDS: [&str; 24] = [
    "between", "BETWEEN", "AND", "OR", "NOT", "IN", "return", "case", "if", "elif", "unless",
    "while", "until", "when", "not", "in", "and", "or", "is", "assert", "guard", "yield", "then",
    "else",
];

pub(super) fn scan<'a>(
    language: Language,
    text: &'a str,
    literals: &[LiteralSpan],
) -> Vec<Raw<'a>> {
    let mut raws: Vec<Raw<'a>> = Vec::new();
    let mut literals = literals.iter().peekable();
    let mut at = 0;
    let mut depth = 0_usize;
    while let Some(c) = text[at..].chars().next() {
        if let Some(literal) = literals.next_if(|literal| literal.start <= at) {
            if literal.start == at && literal.end > at {
                let content = &text[literal.content_start..literal.content_end];
                if language == Language::Go && text[at..].starts_with('`') && is_tag(content) {
                    raws.push(Raw::Tag(content));
                } else {
                    let mut own = literal_text(language, text, *literal);
                    // Python joins literals that follow each other.
                    if language == Language::Python {
                        let last = raws.iter().rposition(|raw| *raw != Raw::Newline);
                        let joined = last.filter(|last| depth > 0 || last + 1 == raws.len());
                        if let Some(last) = joined
                            && (raws[last].is("literal") || matches!(raws[last], Raw::Text(_)))
                        {
                            own = match (&raws[last], own) {
                                (Raw::Text(before), Some(own)) => Some(format!("{before}{own}")),
                                _ => None,
                            };
                            raws.truncate(last);
                        }
                    }
                    raws.push(own.map_or(Raw::Symbol("literal"), Raw::Text));
                }
                at = literal.end;
            }
            continue;
        }
        let rest = &text[at..];
        let point = c == '.'
            && rest[1..].starts_with(|c: char| c.is_ascii_digit())
            && !text[..at].ends_with(|c| is_name(c) || ".)]?".contains(c));
        if c.is_ascii_digit() || point {
            let mut end = 0;
            for (offset, c) in rest.char_indices() {
                let after = &rest[offset + c.len_utf8()..];
                let part = is_name(c)
                    || (c == '.'
                        && !rest[..offset].contains('.')
                        && after.starts_with(|c: char| c.is_ascii_digit()))
                    || (matches!(c, '+' | '-')
                        && rest[..offset].ends_with(['e', 'E'])
                        && !rest.starts_with("0x")
                        && after.starts_with(|c: char| c.is_ascii_digit()));
                if !part {
                    break;
                }
                end = offset + c.len_utf8();
            }
            // A sign belongs to the number unless a value stands before it.
            let signed = raws.last().is_some_and(|raw| raw.is("-") || raw.is("+"))
                && !matches!(
                    raws.len().checked_sub(2).map(|before| &raws[before]),
                    Some(Raw::Word(word)) if !KEYWORDS.contains(word)
                )
                && !matches!(
                    raws.len().checked_sub(2).map(|before| &raws[before]),
                    Some(Raw::Number(_) | Raw::Text(_) | Raw::Symbol(")" | "]"))
                );
            let mut number = canonical_number(&rest[..end]);
            let minus = signed && number.is_some() && raws.pop().is_some_and(|sign| sign.is("-"));
            if let Some(value) = &mut number
                && minus
                && value != "0"
            {
                value.insert(0, '-');
            }
            raws.push(number.map_or(Raw::Symbol("number"), Raw::Number));
            at += end;
            continue;
        }
        // `r#type` is called `type`.
        if language == Language::Rust
            && let Some(name) = rest.strip_prefix("r#")
            && name.starts_with(is_name)
            && !text[..at].ends_with(is_name)
        {
            at += 2;
            continue;
        }
        // So is `` `default` ``.
        if c == '`' && matches!(language, Language::Swift | Language::Kotlin) {
            at += 1;
            continue;
        }
        if is_name(c) || (c == '$' && rest[1..].starts_with(is_name)) {
            let skip = usize::from(c == '$');
            let end = rest[skip..]
                .find(|c| !is_name(c))
                .map_or(rest.len(), |end| skip + end);
            let word = &rest[skip..end];
            at += end;
            // In `r"x"` and `r#"x"#` the prefix belongs to the literal.
            let hashes = text[at..].len() - text[at..].trim_start_matches('#').len();
            let prefix = word.len() <= 2 && language != Language::Go;
            if prefix
                && literals
                    .peek()
                    .is_some_and(|literal| literal.start == at + hashes)
                && (hashes == 0 || word == "r" || word == "br")
            {
                at += hashes;
                continue;
            }
            raws.push(Raw::Word(word));
            continue;
        }
        // `%w[red green]`
        if language == Language::Ruby
            && let Some(list) = rest.strip_prefix("%w").or_else(|| rest.strip_prefix("%i"))
            && let Some(close) = match list.chars().next() {
                Some('[') => Some(']'),
                Some('(') => Some(')'),
                Some('{') => Some('}'),
                _ => None,
            }
            && let Some(end) = list.find(close)
        {
            raws.extend(
                list[1..end]
                    .split_whitespace()
                    .map(|word| Raw::Text(word.to_owned())),
            );
            at += 2 + end + 1;
            continue;
        }
        // A Ruby symbol names what it spells.
        if language == Language::Ruby
            && c == ':'
            && rest[1..].starts_with(is_name)
            && !text[..at].ends_with(|c| is_name(c) || c == ':')
        {
            let end = rest[1..]
                .find(|c| !is_name(c))
                .map_or(rest.len(), |end| end + 1);
            raws.push(Raw::Text(rest[1..end].to_owned()));
            at += end;
            continue;
        }
        if c == '\n' {
            if raws.last() != Some(&Raw::Newline) {
                raws.push(Raw::Newline);
            }
            at += 1;
            continue;
        }
        if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        }
        let len = OPERATORS
            .iter()
            .find(|operator| rest.starts_with(**operator))
            // `limit ?: Int` is Kotlin's; TypeScript writes `limit?: number`.
            .filter(|operator| language != Language::JavaScript || **operator != "?:")
            .map_or(c.len_utf8(), |operator| operator.len());
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        raws.push(Raw::Symbol(&rest[..len]));
        at += len;
    }
    raws
}

/// Whether a raw Go string is a struct tag, as in `json:"name"`.
pub(super) fn is_tag(content: &str) -> bool {
    content.split_once(":\"").is_some_and(|(key, _)| {
        !key.is_empty() && key.chars().all(|c| is_name(c) || c == '-' || c == '.')
    })
}

/// The bracket structure of a span.
pub(super) struct Groups {
    /// The opener that each token stands in.
    pub(super) parent: Vec<Option<usize>>,
    /// The other bracket of an opener or a closer.
    pub(super) partner: Vec<Option<usize>>,
}

impl Groups {
    pub(super) fn new(raws: &[Raw<'_>]) -> Self {
        let mut parent = Vec::with_capacity(raws.len());
        let mut partner = vec![None; raws.len()];
        let mut open: Vec<usize> = Vec::new();
        for (at, raw) in raws.iter().enumerate() {
            if matches!(raw, Raw::Symbol(")" | "]" | "}"))
                && let Some(opener) = open.pop()
            {
                partner[opener] = Some(at);
                partner[at] = Some(opener);
            }
            parent.push(open.last().copied());
            if matches!(raw, Raw::Symbol("(" | "[" | "{")) {
                open.push(at);
            }
        }
        Self { parent, partner }
    }
}
