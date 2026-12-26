//! Tokens for [`crate::core::constraint`] (issues #159 and #164).
//!
//! Outside the formal model, which states what this module owes it (see
//! `formal/NascaProofs/Constraint.lean`). Three passes: [`scan`] reads the
//! comment-stripped text, [`Members`] finds the declarations of enum members,
//! and [`Lexer`] labels the numbers.

use std::collections::{BTreeMap, HashMap};

use crate::core::constraint::{self, Token};
use crate::core::fragment::{Bound, EnumValue};
use crate::core::route_anchor::LiteralSpan;

/// The languages whose enums or strings have rules of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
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
    /// Swift.
    Swift,
    /// PHP.
    Php,
    /// Ruby.
    Ruby,
    /// Any other language.
    Other,
}

/// Whether the span shows that `value` is allowed.
#[must_use]
pub fn value_anchors(
    language: Language,
    text: &str,
    literals: &[LiteralSpan],
    value: &EnumValue,
) -> bool {
    let mut ids = Ids::default();
    let value = match value {
        EnumValue::Text(value) => constraint::Value::Text(ids.text(value)),
        EnumValue::Number(value) => match canonical_number(&value.to_string()) {
            Some(value) => constraint::Value::Number(ids.number(value)),
            None => return false,
        },
    };
    let tokens = tokens(language, text, literals, &[], &mut ids);
    constraint::value_anchors(value, &tokens)
}

/// Whether the span shows the regular expression `pattern` as a whole literal.
#[must_use]
pub fn pattern_anchors(
    language: Language,
    text: &str,
    literals: &[LiteralSpan],
    pattern: &str,
) -> bool {
    // A slash may be escaped or not; it is the same expression.
    let plain = |text: &str| text.replace("\\/", "/");
    let pattern = plain(pattern);
    let raws = scan(language, text, literals);
    let groups = Groups::new(&raws);
    let flagged = |at: usize| has_flag(&raws, &groups, at);
    (0..raws.len()).any(|at| match &raws[at] {
        Raw::Text(raw) => {
            let own = plain(raw);
            let inner = (language == Language::Php)
                .then(|| php_pattern(raw).map(plain))
                .flatten();
            (own == pattern || inner.as_ref() == Some(&pattern)) && !flagged(at)
        }
        _ => false,
    })
}

/// The expression between the delimiters that PHP writes into the string, as in
/// `"/^a$/"`, or in Laravel's `"required|regex:/^a$/"`. `None` with a flag.
fn php_pattern(text: &str) -> Option<&str> {
    let rule = text
        .match_indices("regex:")
        .map(|(at, _)| at)
        // `not_regex:` says the opposite.
        .find(|at| *at == 0 || text[..*at].ends_with('|'))
        .map_or(text, |at| &text[at + "regex:".len()..]);
    let own = rule.strip_prefix('/')?;
    let end = own
        .match_indices('/')
        .map(|(at, _)| at)
        .find(|at| !own[..*at].ends_with('\\'))?;
    let flags = own[end + 1..].split('|').next()?;
    let known = flags.chars().all(|c| c.is_ascii_alphabetic());
    (known && !changes_matches(flags)).then(|| &own[..end])
}

/// Words that change what a regular expression matches.
const FLAGS: [&str; 8] = [
    "ignorecase",
    "caseinsensitive",
    "multiline",
    "dotmatcheslineseparators",
    "dotmatchesnewline",
    "dotall",
    "verbose",
    "ignorewhitespace",
];

/// Whether the call with the regular expression at `at` gives it a flag. A flag
/// changes what the expression accepts, and a pattern cannot say it.
fn has_flag(raws: &[Raw<'_>], groups: &Groups, at: usize) -> bool {
    let open = groups.parent[at].filter(|open| raws[*open].is("("));
    let end = match open {
        Some(open) => groups.partner[open].unwrap_or(raws.len()),
        // The span may start inside the call.
        None => (at + 1..raws.len())
            .find(|at| {
                let goes_on = groups.parent[*at].is_none() && raws[*at - 1].is(",");
                raws[*at].is(")") || (raws[*at] == Raw::Newline && !goes_on)
            })
            .unwrap_or(raws.len()),
    };
    let named = |from: usize, end: usize| {
        (from + 1..end).any(|at| match raws[at] {
            Raw::Word(word) => {
                raws[at - 1].is(".") && matches!(word, "I" | "M" | "S" | "X")
                    || FLAGS.contains(&normalized(word).as_str())
                        // Another key of an object that is no call.
                        && (open.is_some() || !raws.get(at + 1).is_some_and(|raw| raw.is(":")))
            }
            _ => false,
        })
    };
    if named(open.unwrap_or(at), end) {
        return true;
    }
    // `"^a$".toRegex(RegexOption.IGNORE_CASE)`
    let mut chained = (at + 1..raws.len()).filter(|at| raws[*at] != Raw::Newline);
    if let (Some(dot), Some(word), Some(call)) = (chained.next(), chained.next(), chained.next())
        && raws[dot].is(".")
        && raws[word].is_word("toRegex")
        && named(call, groups.partner[call].unwrap_or(raws.len()))
    {
        return true;
    }
    // `new RegExp("^a$", "i")`, but not `.regex(/^a$/, "mix")`
    let constructs = groups.parent[at].is_none_or(|open| {
        raws[open].is("(")
            && open.checked_sub(1).is_some_and(|callee| {
                matches!(raws[callee], Raw::Word(word)
                    if matches!(word, "new" | "matches" | "Matches")
                        || normalized(word).ends_with("regexp"))
            })
    });
    let mut after = raws[at + 1..end].iter().filter(|raw| **raw != Raw::Newline);
    if constructs
        && after.next().is_some_and(|raw| raw.is(","))
        && matches!(after.next(), Some(Raw::Text(flags)) if changes_matches(flags))
        && !after.next().is_some_and(|raw| raw.is(":"))
    {
        return true;
    }
    // `RegexBuilder::new("^a$").case_insensitive(true)`
    let mut next = end + 1;
    while open.is_some() {
        while raws.get(next) == Some(&Raw::Newline) {
            next += 1;
        }
        let Some([dot, Raw::Word(word), call]) = raws.get(next..next + 3) else {
            return false;
        };
        if !dot.is(".") || !call.is("(") {
            return false;
        }
        let off = raws.get(next + 3).is_some_and(|raw| raw.is_word("false"));
        if FLAGS.contains(&normalized(word).as_str()) && !off {
            return true;
        }
        let Some(close) = groups.partner[next + 2] else {
            return false;
        };
        next = close + 1;
    }
    false
}

/// Whether `flags` are those of a regular expression and one of them changes
/// which texts it matches.
fn changes_matches(flags: &str) -> bool {
    flags.chars().all(|c| "dgimsuvxy".contains(c)) && flags.contains(['i', 'm', 's', 'x'])
}

/// Whether the span shows `value` where it can be the bound `bound` of the
/// element that is called `own` on the wire or in the code.
#[must_use]
pub fn bound_anchors(
    language: Language,
    text: &str,
    literals: &[LiteralSpan],
    own: &[&str],
    bound: Bound,
    value: &serde_json::Number,
) -> bool {
    let mut ids = Ids::default();
    let Some(value) = canonical_number(&value.to_string()) else {
        return false;
    };
    let value = ids.number(value);
    let tokens = tokens(language, text, literals, own, &mut ids);
    constraint::bound_anchors(
        |label| ids.meanings.get(&label).copied(),
        bound as u64,
        value,
        &tokens,
    )
}

/// Equal texts, numbers and labels get equal ids.
#[derive(Default)]
struct Ids {
    ids: HashMap<(u8, String), u64>,
    meanings: BTreeMap<u64, &'static [u64]>,
}

impl Ids {
    fn id(&mut self, kind: u8, text: String) -> u64 {
        let next = self.ids.len() as u64;
        *self.ids.entry((kind, text)).or_insert(next)
    }

    fn text(&mut self, text: &str) -> u64 {
        self.id(0, text.to_owned())
    }

    fn number(&mut self, canonical: String) -> u64 {
        self.id(1, canonical)
    }

    fn label(&mut self, name: &str) -> u64 {
        let name = normalized(name);
        let meaning = meaning(&name);
        let id = self.id(2, name);
        if let Some(bounds) = meaning {
            self.meanings.insert(id, bounds);
        }
        id
    }
}

/// `max_length`, `maxLength` and `MaxLength` are one label.
fn normalized(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

const MIN: u64 = Bound::Minimum as u64;
const MAX: u64 = Bound::Maximum as u64;
const ABOVE: u64 = Bound::ExclusiveMinimum as u64;
const BELOW: u64 = Bound::ExclusiveMaximum as u64;
const MIN_LENGTH: u64 = Bound::MinLength as u64;
const MAX_LENGTH: u64 = Bound::MaxLength as u64;
const MIN_ITEMS: u64 = Bound::MinItems as u64;
const MAX_ITEMS: u64 = Bound::MaxItems as u64;

/// The label of a number that is no bound.
const DEFAULT: &str = "default";

/// The bounds that a [`normalized`] label can mean, or `None` for a label that
/// can mean any of them.
fn meaning(label: &str) -> Option<&'static [u64]> {
    Some(match label {
        "minimum" | "ge" | "gte" | "minvalue" | "greaterthanorequal" | "greaterthanorequalto" => {
            &[MIN]
        }
        "maximum" | "le" | "lte" | "maxvalue" | "lessthanorequal" | "lessthanorequalto" => &[MAX],
        // `inclusive = false` makes these exclusive.
        "decimalmin" => &[MIN, ABOVE],
        "decimalmax" => &[MAX, BELOW],
        "gt" | "greater" | "greaterthan" | "morethan" | "exclusiveminimum" | "exclusivemin" => {
            &[ABOVE]
        }
        "lt" | "less" | "lessthan" | "exclusivemaximum" | "exclusivemax" => &[BELOW],
        "exclusivebetween" => &[ABOVE, BELOW],
        "min" => &[MIN, MIN_LENGTH, MIN_ITEMS],
        "max" => &[MAX, MAX_LENGTH, MAX_ITEMS],
        // After `dive`, the rules of a Go tag are those of the items.
        "divemin" => &[MIN, MIN_LENGTH],
        "divemax" => &[MAX, MAX_LENGTH],
        "minlength" | "minimumlength" | "minlen" | "minsize" => &[MIN_LENGTH, MIN_ITEMS],
        "maxlength" | "maximumlength" | "maxlen" | "maxsize" | "stringlength" => {
            &[MAX_LENGTH, MAX_ITEMS]
        }
        "minitems" => &[MIN_ITEMS],
        "maxitems" => &[MAX_ITEMS],
        "len" | "length" | "size" => &[MIN_LENGTH, MAX_LENGTH, MIN_ITEMS, MAX_ITEMS],
        "multipleof" | "decimalplaces" | "status" | "statuscode" | "loaddefault"
        | "dumpdefault" | "missing" | "initial" | "fallback" => &[],
        "maxdigits" => &[],
        _ if label.starts_with(DEFAULT)
            || label.ends_with("example")
            || label.ends_with("examples") =>
        {
            &[]
        }
        _ => return None,
    })
}

/// Calls that take the default first, or as their only argument.
const DEFAULT_CALLS: [&str; 17] = [
    "field",
    "query",
    "body",
    "path",
    "header",
    "cookie",
    "form",
    "param",
    "unwrapor",
    "orelse",
    "getordefault",
    "valueor",
    "ordefault",
    "withdefault",
    "mapor",
    "catch",
    "prefault",
];

/// Calls whose numbers bound nothing: they compute a value or answer a request.
const CLAMPS: [&str; 10] = [
    "parseint",
    "tofixed",
    "httpexception",
    "abort",
    "clamp",
    "minof",
    "maxof",
    "coerceatmost",
    "coerceatleast",
    "coercein",
];

/// Calls around a number that leave it the number it is.
const WRAPPERS: [&str; 9] = [
    "Some",
    "Decimal",
    "BigDecimal",
    "BigInteger",
    "BigInt",
    "Number",
    "int",
    "float",
    "new",
];

/// Annotations that give a member its wire name.
const RENAMES: [&str; 8] = [
    "SerialName",
    "JsonProperty",
    "SerializedName",
    "Json",
    "EnumMember",
    "JsonStringEnumMemberName",
    "JsonPropertyName",
    "XmlEnumValue",
];

/// How many tokens a declaration is read in each direction, so that long spans
/// take linear time.
const LOOKAHEAD: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Raw<'a> {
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
    fn is(&self, symbol: &str) -> bool {
        matches!(self, Raw::Symbol(own) if *own == symbol)
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self, Raw::Word(own) if *own == word)
    }

    /// `=`, `:`, `:=`.
    fn assigns(&self) -> bool {
        self.is("=") || self.is(":") || self.is(":=")
    }
}

/// Longest first.
const OPERATORS: [&str; 41] = [
    "<<=", ">>=", "===", "!==", "<=>", "**=", "||=", "&&=", "??=", "//=", "...", "..=", "..<",
    "?->", "==", "!=", "<=", ">=", "=>", "=~", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    ".=", ":=", "::", "->", "<-", "||", "&&", "??", "..", "?:", "?.", "!!", "**",
];

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// One spelling for every way to write a number: its sign, its digits without
/// zeros at either end, and the power of ten.
fn canonical_number(text: &str) -> Option<String> {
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
fn number_end(text: &str) -> usize {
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

fn is_number_suffix(suffix: &str) -> bool {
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
fn literal_text(language: Language, text: &str, literal: LiteralSpan) -> Option<String> {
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
fn unescaped(language: Language, content: &str, plain: bool) -> String {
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
const KEYWORDS: [&str; 24] = [
    "between", "BETWEEN", "AND", "OR", "NOT", "IN", "return", "case", "if", "elif", "unless",
    "while", "until", "when", "not", "in", "and", "or", "is", "assert", "guard", "yield", "then",
    "else",
];

fn scan<'a>(language: Language, text: &'a str, literals: &[LiteralSpan]) -> Vec<Raw<'a>> {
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
fn is_tag(content: &str) -> bool {
    content.split_once(":\"").is_some_and(|(key, _)| {
        !key.is_empty() && key.chars().all(|c| is_name(c) || c == '-' || c == '.')
    })
}

/// The bracket structure of a span.
struct Groups {
    /// The opener that each token stands in.
    parent: Vec<Option<usize>>,
    /// The other bracket of an opener or a closer.
    partner: Vec<Option<usize>>,
}

impl Groups {
    fn new(raws: &[Raw<'_>]) -> Self {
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

/// The enum members of a span: the texts that each can be sent as, empty where
/// the name says nothing.
#[derive(Default)]
struct Members {
    texts: BTreeMap<usize, Vec<String>>,
    renamed: Vec<usize>,
}

struct Item {
    name: usize,
    attributes: Vec<(usize, usize)>,
    payload: bool,
}

impl Members {
    fn new(language: Language, raws: &[Raw<'_>], groups: &Groups) -> Self {
        let mut members = Self::default();
        match language {
            Language::Python => members.python(raws, groups),
            Language::Swift => members.swift(raws, groups),
            Language::Rust | Language::Java | Language::Kotlin | Language::Csharp => {
                let mut declared = false;
                for at in 0..raws.len() {
                    if !raws[at].is_word("enum") {
                        continue;
                    }
                    declared = true;
                    let body = (at..raws.len())
                        .take(LOOKAHEAD)
                        .take_while(|next| !raws[*next].is(";"))
                        .find(|next| {
                            raws[*next].is("{") && groups.parent[*next] == groups.parent[at]
                        });
                    if let Some(open) = body {
                        let close = groups.partner[open].unwrap_or(raws.len());
                        let items = items(language, raws, groups, open + 1, close, false);
                        let rules = (language == Language::Rust)
                            .then(|| rename_rules(raws, groups, at))
                            .flatten();
                        members.add(language, raws, items, rules.as_deref());
                    }
                }
                if !declared {
                    let items = items(language, raws, groups, 0, raws.len(), true);
                    members.add(language, raws, items, None);
                }
            }
            _ => {}
        }
        members
    }

    fn add(
        &mut self,
        language: Language,
        raws: &[Raw<'_>],
        items: Vec<Item>,
        rules: Option<&[String]>,
    ) {
        // `@JsonValue` or `@get:JsonValue`, but not an import of it.
        let all_renamed = (1..raws.len()).any(|mut at| {
            if !raws[at].is_word("JsonValue") {
                return false;
            }
            while at >= 2 && raws[at - 1].is(".") {
                at -= 2;
            }
            at >= 1 && (raws[at - 1].is("@") || raws[at - 1].is(":"))
        });
        for item in items {
            let Raw::Word(name) = raws[item.name] else {
                continue;
            };
            let mut renamed = all_renamed && language != Language::Rust;
            let mut skipped = item.payload && language == Language::Rust;
            for (from, to) in item.attributes {
                let attribute = &raws[from..to];
                let has = |word: &str| attribute.iter().any(|raw| raw.is_word(word));
                if language == Language::Rust {
                    renamed |= has("serde") && has("rename");
                    skipped |= has("serde") && has("skip");
                } else {
                    let text = attribute.iter().any(|raw| matches!(raw, Raw::Text(_)));
                    renamed |= text && RENAMES.iter().any(|rename| has(rename));
                }
            }
            let texts = match (language, rules) {
                _ if skipped => Vec::new(),
                (Language::Rust, Some(rules)) => rules
                    .iter()
                    .filter_map(|rule| serde_variant(rule, name))
                    .collect(),
                (Language::Rust, None) => std::iter::once(name.to_owned())
                    .chain(
                        SERDE_RULES
                            .iter()
                            .filter_map(|rule| serde_variant(rule, name)),
                    )
                    .collect(),
                _ => vec![name.to_owned()],
            };
            self.texts.insert(item.name, texts);
            if renamed {
                self.renamed.push(item.name);
            }
        }
    }

    /// `FAST = auto()` in a `StrEnum`.
    fn python(&mut self, raws: &[Raw<'_>], groups: &Groups) {
        let mut strings = false;
        // A class can say itself what `auto()` makes.
        if raws.iter().any(|raw| raw.is_word("_generate_next_value_")) {
            return;
        }
        for at in 0..raws.len() {
            if raws[at].is_word("class") {
                strings = raws.get(at + 2).is_some_and(|raw| raw.is("(")) && {
                    let close = groups.partner[at + 2].unwrap_or(raws.len());
                    raws[at + 2..close].iter().any(|raw| raw.is_word("StrEnum"))
                };
            }
            let Raw::Word(name) = raws[at] else {
                continue;
            };
            let value = match raws.get(at + 1..) {
                Some([equals, Raw::Word(_), dot, value @ ..]) if equals.is("=") && dot.is(".") => {
                    value
                }
                Some([equals, value @ ..]) if equals.is("=") => value,
                _ => continue,
            };
            let starts = at == 0 || raws[at - 1] == Raw::Newline;
            if strings
                && starts
                && matches!(value, [auto, open, ..] if auto.is_word("auto") && open.is("("))
            {
                self.texts.insert(at, vec![name.to_lowercase()]);
            }
        }
    }

    /// `case active, done = "finished"`.
    fn swift(&mut self, raws: &[Raw<'_>], groups: &Groups) {
        // An enum that is declared in the span has to be one of strings.
        let mut strings = true;
        for at in 0..raws.len() {
            if raws[at].is_word("enum") {
                strings = raws[at..]
                    .iter()
                    .take(LOOKAHEAD)
                    .take_while(|raw| !raw.is("{"))
                    .any(|raw| raw.is_word("String"));
            }
            if !strings || !raws[at].is_word("case") {
                continue;
            }
            let end = (at..raws.len())
                .take(LOOKAHEAD)
                .find(|end| raws[*end].is(";") || raws[*end].is("}") || raws[*end] == Raw::Newline)
                .unwrap_or(raws.len().min(at + LOOKAHEAD));
            // `case .active:` and `case active:` belong to a switch.
            if raws[at + 1..end]
                .iter()
                .any(|raw| raw.is(":") || raw.is("."))
            {
                continue;
            }
            for name in at + 1..end {
                if let Raw::Word(text) = raws[name]
                    && groups.parent[name] == groups.parent[at]
                    && (name == at + 1 || raws[name - 1].is(","))
                    && !raws.get(name + 1).is_some_and(|raw| raw.is("("))
                {
                    self.texts.insert(name, vec![text.to_owned()]);
                }
            }
        }
    }
}

/// The members between two brackets. `alone` is a span without the declaration
/// of the enum: there every item has to look like a member.
fn items(
    language: Language,
    raws: &[Raw<'_>],
    groups: &Groups,
    from: usize,
    to: usize,
    alone: bool,
) -> Vec<Item> {
    let mut found = Vec::new();
    let skip = |at: usize| groups.partner[at].map_or(to, |close| close + 1).min(to);
    let blank = |mut at: usize| {
        while at < to && raws[at] == Raw::Newline {
            at += 1;
        }
        at
    };
    // The span may end with the bracket that closes the enum.
    let over = |mut at: usize| {
        while at < to && (raws[at] == Raw::Newline || raws[at].is("}") || raws[at].is(";")) {
            at += 1;
        }
        at >= to
    };
    let mut at = blank(from);
    while at < to {
        if alone && !found.is_empty() && over(at) {
            return found;
        }
        let mut attributes = Vec::new();
        loop {
            let start = at;
            let next = |offset: usize| raws.get(at + offset).filter(|_| at + offset < to);
            if language == Language::Rust && raws[at].is("#") && next(1).is_some_and(|r| r.is("["))
            {
                at = skip(at + 1);
            } else if language == Language::Csharp && raws[at].is("[") {
                at = skip(at);
            } else if raws[at].is("@") && matches!(next(1), Some(Raw::Word(_))) {
                at += 2;
                while at + 1 < to && raws[at].is(".") {
                    at += 2;
                }
                if at < to && raws[at].is("(") {
                    at = skip(at);
                }
            } else {
                break;
            }
            attributes.push((start, at));
            at = blank(at);
            if at >= to {
                return found;
            }
        }
        let name = at;
        let mut good = matches!(raws[at], Raw::Word(word)
            if !alone || word.starts_with(|c: char| c.is_uppercase()));
        let mut payload = false;
        if good {
            at = blank(at + 1);
            while at < to && (raws[at].is("(") || raws[at].is("{")) {
                payload = true;
                at = blank(skip(at));
            }
            if at < to && raws[at].is("=") && matches!(language, Language::Rust | Language::Csharp)
            {
                while at < to && !raws[at].is(",") {
                    at = if matches!(raws[at], Raw::Symbol("(" | "[" | "{")) {
                        skip(at)
                    } else {
                        at + 1
                    };
                }
            }
            let closes = |raw: &Raw<'_>| raw.is(",") || raw.is(";") || raw.is("}");
            good = at >= to || closes(&raws[at]);
        }
        if good {
            found.push(Item {
                name,
                attributes,
                payload,
            });
        } else if alone {
            return Vec::new();
        }
        while at < to && !raws[at].is(",") && !raws[at].is(";") && !raws[at].is("}") {
            at = if matches!(raws[at], Raw::Symbol("(" | "[" | "{")) {
                skip(at)
            } else {
                at + 1
            };
        }
        // After `;` a Java enum has its fields and methods.
        if at >= to || !raws[at].is(",") {
            if alone && !over(at) {
                return Vec::new();
            }
            return found;
        }
        at = blank(at + 1);
    }
    found
}

const SERDE_RULES: [&str; 8] = [
    "lowercase",
    "UPPERCASE",
    "PascalCase",
    "camelCase",
    "snake_case",
    "SCREAMING_SNAKE_CASE",
    "kebab-case",
    "SCREAMING-KEBAB-CASE",
];

/// What serde's `rename_all` makes of the name of a variant.
#[must_use]
pub fn serde_variant(rule: &str, name: &str) -> Option<String> {
    let snake = || {
        let mut out = String::new();
        for (at, c) in name.char_indices() {
            if at > 0 && c.is_uppercase() {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        }
        out
    };
    Some(match rule {
        "lowercase" => name.to_ascii_lowercase(),
        "UPPERCASE" => name.to_ascii_uppercase(),
        "PascalCase" => name.to_owned(),
        "camelCase" => {
            let mut chars = name.chars();
            let first = chars.next()?;
            format!("{}{}", first.to_ascii_lowercase(), chars.as_str())
        }
        "snake_case" => snake(),
        "SCREAMING_SNAKE_CASE" => snake().to_ascii_uppercase(),
        "kebab-case" => snake().replace('_', "-"),
        "SCREAMING-KEBAB-CASE" => snake().to_ascii_uppercase().replace('_', "-"),
        _ => return None,
    })
}

/// The arguments of serde's `rename_all` in the attributes before an `enum`.
fn rename_rules(raws: &[Raw<'_>], groups: &Groups, keyword: usize) -> Option<Vec<String>> {
    let mut at = keyword;
    while at > 0 {
        at -= 1;
        match &raws[at] {
            Raw::Newline | Raw::Word("pub") => {}
            Raw::Symbol(")") => at = groups.partner[at]?,
            Raw::Symbol("]") => {
                let open = groups.partner[at]?;
                let attribute = &raws[open..at];
                let rule = attribute.iter().position(|raw| raw.is_word("rename_all"));
                if let Some(rule) = rule
                    && attribute.iter().any(|raw| raw.is_word("serde"))
                {
                    let from = open + rule + 1;
                    let end = match groups.partner[from] {
                        Some(close) if raws[from].is("(") => close,
                        _ => (from + 2).min(at),
                    };
                    let rules = raws[from..end].iter().filter_map(|raw| match raw {
                        Raw::Text(rule) => Some(rule.clone()),
                        _ => None,
                    });
                    return Some(rules.collect());
                }
                at = open.checked_sub(1)?;
            }
            _ => return None,
        }
    }
    None
}

fn tokens(
    language: Language,
    text: &str,
    literals: &[LiteralSpan],
    own: &[&str],
    ids: &mut Ids,
) -> Vec<Token> {
    let raws = scan(language, text, literals);
    let groups = Groups::new(&raws);
    let members = Members::new(language, &raws, &groups);
    let lexer = Lexer {
        language,
        raws: &raws,
        groups: &groups,
        own,
        ids,
        out: Vec::with_capacity(raws.len()),
    };
    lexer.run(&members)
}

/// What the arguments of a call mean.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Arguments {
    /// No number is a bound.
    Clamp,
    /// The first is a minimum and the second a maximum.
    Range,
}

struct Lexer<'a, 'b> {
    language: Language,
    raws: &'b [Raw<'a>],
    groups: &'b Groups,
    /// The names of the element.
    own: &'b [&'b str],
    ids: &'b mut Ids,
    out: Vec<Token>,
}

impl Lexer<'_, '_> {
    fn run(mut self, members: &Members) -> Vec<Token> {
        let raws = self.raws;
        let mut calls: BTreeMap<usize, Arguments> = BTreeMap::new();
        // The variable that is being declared in each group.
        let mut declared: BTreeMap<Option<usize>, String> = BTreeMap::new();
        let mut at = 0;
        while at < raws.len() {
            let parent = self.groups.parent[at];
            let arguments = parent.and_then(|parent| calls.get(&parent).copied());
            if (raws[at].is("[") || raws[at].is("{"))
                && self.excludes(at, arguments == Some(Arguments::Clamp))
            {
                calls.insert(at, Arguments::Clamp);
            }
            if let Some(texts) = members.texts.get(&at) {
                if members.renamed.contains(&at) {
                    self.out.push(Token::Renamed);
                }
                let texts: Vec<u64> = texts.iter().map(|text| self.ids.text(text)).collect();
                self.out.push(if texts.is_empty() {
                    Token::Symbol
                } else {
                    Token::Member(texts)
                });
                at += 1;
                if raws.get(at).is_some_and(|raw| raw.is("=")) {
                    // Only Swift sends the value that is written here.
                    self.out.push(match self.language {
                        Language::Swift => Token::Assign,
                        _ => Token::Symbol,
                    });
                    at += 1;
                }
                continue;
            }
            match &raws[at] {
                Raw::Word(word) => {
                    // `limit?: number`
                    let optional = raws.get(at + 1).is_some_and(|raw| raw.is("?"))
                        && raws.get(at + 2).is_some_and(|raw| raw.is(":"));
                    let next = at + 1 + usize::from(optional);
                    match raws.get(next) {
                        // In `limit: int = 10` it is `limit` that is given 10.
                        Some(raw) if raw.is("=") && declared.contains_key(&parent) => {
                            self.out.push(Token::Symbol);
                            at += 1;
                        }
                        Some(raw) if raw.assigns() || self.pairs(raw) => {
                            self.assignment(at, next, word, &mut declared);
                            at = next + 1;
                        }
                        Some(raw) if raw.is("(") => {
                            self.call(at, word, &mut calls);
                            at = next + 1;
                        }
                        _ if *word == "new" && self.labelled().is_some() => at += 1,
                        _ => {
                            self.out.push(Token::Symbol);
                            at += 1;
                            if *word == "or" {
                                self.fallback(at);
                            }
                        }
                    }
                    continue;
                }
                Raw::Text(text) => {
                    let bound = self
                        .labelled()
                        .and_then(|label| self.ids.meanings.get(&label))
                        .is_some_and(|bounds| !bounds.is_empty());
                    let number = bound.then(|| canonical_number(text)).flatten();
                    let token = match number {
                        Some(number) => Token::Number(self.ids.number(number)),
                        None => Token::Literal(self.ids.text(text)),
                    };
                    self.out.push(token);
                    if self.language == Language::Php {
                        self.rules(text);
                    }
                    // `"maximum": 100`
                    if raws
                        .get(at + 1)
                        .is_some_and(|raw| raw.is(":") || self.pairs(raw))
                    {
                        self.assignment(at, at + 1, text, &mut declared);
                        at += 1;
                    }
                }
                Raw::Tag(tag) => self.tag(at, tag),
                // What `1024 * 1024` makes is not in the span.
                Raw::Number(_) if self.is_operand(at) => self.out.push(Token::Symbol),
                Raw::Number(number) => {
                    if self.labelled().is_none()
                        && arguments.is_none()
                        && let Some(name) = self.distant_label(at)
                    {
                        self.label(&name, Token::Assign);
                    }
                    if self.labelled().is_none() && self.is_excluded(at) {
                        self.label("lt", Token::Assign);
                    }
                    if self.labelled().is_none() {
                        match arguments {
                            Some(Arguments::Clamp) => self.label(DEFAULT, Token::Assign),
                            Some(Arguments::Range) => self.label("maximum", Token::Assign),
                            None if self.looked_up(at) => self.label(DEFAULT, Token::Assign),
                            None => {}
                        }
                    }
                    // `examples={"small": {"value": 7}}`
                    if arguments == Some(Arguments::Clamp)
                        && self
                            .labelled()
                            .is_some_and(|label| !self.ids.meanings.contains_key(&label))
                    {
                        self.label(DEFAULT, Token::Assign);
                    }
                    let number = self.ids.number(number.clone());
                    self.out.push(Token::Number(number));
                }
                Raw::Newline => {
                    // A line end closes no token, only a declaration.
                    if !self.after_annotation(at) {
                        declared.remove(&parent);
                    }
                }
                Raw::Symbol("=") => match declared.remove(&parent) {
                    Some(name) => self.label(&name, Token::Assign),
                    // `public int Limit { get; set; } = 20;`
                    None if at > 0 && raws[at - 1].is("}") => self.label(DEFAULT, Token::Assign),
                    None => self.out.push(Token::Assign),
                },
                Raw::Symbol("(") => self.out.push(Token::Opener),
                Raw::Symbol(symbol) => {
                    if matches!(*symbol, "," | ";") {
                        declared.remove(&parent);
                    }
                    self.out.push(Token::Symbol);
                    if matches!(*symbol, "||" | "??" | "?:" | "||=" | "??=") {
                        self.fallback(at + 1);
                    }
                }
            }
            at += 1;
        }
        self.out
    }

    /// `=>` between a key and its value.
    fn pairs(&self, raw: &Raw<'_>) -> bool {
        matches!(self.language, Language::Php | Language::Ruby) && raw.is("=>")
    }

    fn label(&mut self, name: &str, mark: Token) {
        let label = self.ids.label(name);
        self.out.extend([Token::Label(label), mark]);
    }

    /// The label that the next token gets.
    fn labelled(&self) -> Option<u64> {
        match self.out.as_slice() {
            [.., Token::Label(label), Token::Assign | Token::Opener] => Some(*label),
            _ => None,
        }
    }

    /// Whether the numbers in the bracket at `at` are no bounds, as in
    /// `examples=[50]`. `outer` says so of the bracket around it.
    fn excludes(&self, at: usize, outer: bool) -> bool {
        // Ruby's `[limit, 100].min`
        let clamp = self.raws[at].is("[")
            && self.groups.partner[at].is_some_and(|close| {
                matches!(
                    self.raws.get(close + 1..close + 3),
                    Some([dot, Raw::Word("min" | "max")]) if dot.is(".") || dot.is("&.")
                )
            });
        // `min([limit, 100])`
        if clamp || (outer && at > 0 && self.raws[at - 1].is("(")) {
            return true;
        }
        if self.labelled().is_none() {
            return outer;
        }
        // `None` after a type, as in `limit: list[int] = [50]`.
        let name = self.name_before(at);
        match name.and_then(|name| meaning(&normalized(name))) {
            Some(bounds) if !name.is_some_and(|name| self.is_own(name)) => bounds.is_empty(),
            // `limit = [50]` is a default, but `limit: { max: [50, "too big"] }`
            // describes the element.
            _ => {
                let list = self.raws[at].is("[")
                    && matches!(self.raws.get(at + 1), Some(Raw::Number(_)))
                    && !self.raws[at - 1].is(":")
                    && !self.raws[at - 1].is("=>");
                let default = self
                    .labelled()
                    .and_then(|label| self.ids.meanings.get(&label))
                    .is_some_and(|bounds| bounds.is_empty());
                outer || (list && default)
            }
        }
    }

    /// The name in front of the mark or bracket that stands before `at`.
    fn name_before(&self, at: usize) -> Option<&str> {
        match self.raws.get(at.checked_sub(2)?)? {
            Raw::Word(name) => Some(name),
            Raw::Text(name) => Some(name),
            _ => None,
        }
    }

    /// The label of the number at `at` that does not stand right before it: in
    /// `min: [1, "too small"]`, and in `default: () => 20`.
    fn distant_label(&self, at: usize) -> Option<String> {
        let before = |back: usize| at.checked_sub(back).map(|at| &self.raws[at]);
        let marked = |back: usize| {
            before(back).is_some_and(|raw| raw.assigns() || raw.is("(") || self.pairs(raw))
        };
        let first = before(1)?.is("[") && marked(2);
        let made = before(1)?.is("=>") && before(2)?.is(")") && before(3)?.is("(") && marked(4);
        let name = self.name_before(if first {
            at - 1
        } else if made {
            at - 3
        } else {
            return None;
        })?;
        let bounds = meaning(&normalized(name)).filter(|_| !self.is_own(name))?;
        (first != bounds.is_empty()).then(|| name.to_owned())
    }

    /// Whether the number at `at` is part of a calculation.
    fn is_operand(&self, at: usize) -> bool {
        let operator = |raw: &Raw<'_>| {
            matches!(
                raw,
                Raw::Symbol("*" | "/" | "%" | "+" | "-" | "**" | "<<" | ">>")
            )
        };
        self.raws.get(at + 1).is_some_and(operator)
            || at.checked_sub(1).is_some_and(|at| operator(&self.raws[at]))
    }

    /// Whether the number at `at` ends a range that it is not in, as in `1..100`.
    fn is_excluded(&self, at: usize) -> bool {
        match at.checked_sub(1).map(|at| &self.raws[at]) {
            Some(Raw::Symbol("..<") | Raw::Word("until")) => true,
            Some(Raw::Symbol("..")) => self.language == Language::Rust,
            Some(Raw::Symbol("...")) => self.language == Language::Ruby,
            _ => false,
        }
    }

    /// The label of the annotation at `at`. Its other argument says whether
    /// `@DecimalMin` allows the number itself.
    fn annotation(&self, at: usize, word: &str) -> String {
        let (inclusive, exclusive) = match normalized(word).as_str() {
            "decimalmin" => ("minimum", "gt"),
            "decimalmax" => ("maximum", "lt"),
            _ => return word.to_owned(),
        };
        let Some(close) = self.groups.partner.get(at + 1).copied().flatten() else {
            return word.to_owned();
        };
        let excluded = self.raws[at + 1..close].windows(3).any(|raws| {
            raws[0].is_word("inclusive") && raws[1].is("=") && raws[2].is_word("false")
        });
        if excluded { exclusive } else { inclusive }.to_owned()
    }

    fn is_own(&self, name: &str) -> bool {
        self.own
            .iter()
            .any(|own| normalized(own) == normalized(name))
    }

    /// The word before the `(` that `at` stands in.
    fn callee(&self, at: usize) -> Option<(usize, &str)> {
        let open = self.groups.parent[at].filter(|open| self.raws[*open].is("("))?;
        match self.raws.get(open.checked_sub(1)?)? {
            Raw::Word(word) => Some((open - 1, word)),
            _ => None,
        }
    }

    /// Whether the word at `at` names an annotation, with or without a package.
    fn is_annotation(&self, mut at: usize) -> bool {
        while at >= 2 && self.raws[at - 1].is(".") {
            at -= 2;
        }
        at >= 1 && self.raws[at - 1].is("@")
    }

    /// The name at `at` is given what follows the mark at `mark`.
    fn assignment(
        &mut self,
        at: usize,
        mark: usize,
        name: &str,
        declared: &mut BTreeMap<Option<usize>, String>,
    ) {
        // `@Max(value = 100)`
        if self.raws[mark].is("=")
            && name.eq_ignore_ascii_case("value")
            && let Some((callee, word)) = self.callee(at)
            && (self.is_annotation(callee) || self.language == Language::Csharp)
        {
            let label = self.annotation(callee, word);
            self.label(&label, Token::Opener);
            return;
        }
        let bounds = meaning(&normalized(name)).is_some_and(|bounds| !bounds.is_empty());
        let default = if self.is_own(name) {
            // `max: 100` and `Field(max=100)` are still the bound of an element
            // called `max`; `max: int = 100` and `int max = 100` are not.
            let number = matches!(self.raws.get(mark + 1), Some(Raw::Number(_)));
            let typed = at > 0 && matches!(self.raws[at - 1], Raw::Word(_));
            let argument = self.raws[mark].is("=") && !typed && self.is_argument(at);
            !(bounds && number && (argument || !self.raws[mark].is("=")))
        } else {
            !bounds && self.declares_own(at)
        };
        let name = match name {
            _ if default => DEFAULT,
            // Rails: `length: { minimum: 2 }`
            "minimum" if self.language == Language::Ruby => "min",
            "maximum" if self.language == Language::Ruby => "max",
            _ => name,
        };
        self.label(name, Token::Assign);
        if self.raws[mark].is(":") {
            declared.insert(self.groups.parent[at], name.to_owned());
        }
    }

    /// Whether `at` stands in the arguments of a call and not in the parameters
    /// of a function.
    fn is_argument(&self, at: usize) -> bool {
        self.callee(at).is_some_and(|(callee, _)| {
            !matches!(
                callee.checked_sub(1).map(|before| &self.raws[before]),
                Some(Raw::Word("def" | "fn" | "func" | "function" | "fun"))
            )
        })
    }

    /// Whether the declaration around `at` holds the wire name of the element,
    /// as in `[FromQuery(Name = "page_size")] int limit = 10`.
    fn declares_own(&self, at: usize) -> bool {
        let parent = self.groups.parent[at];
        let ends = |at: usize| {
            self.groups.parent[at] == parent
                && (matches!(self.raws[at], Raw::Symbol("," | ";"))
                    || (self.raws[at] == Raw::Newline && !self.after_annotation(at)))
                || Some(at) == parent
                || parent.is_some_and(|open| self.groups.partner[open] == Some(at))
        };
        let own =
            |raw: &Raw<'_>| matches!(raw, Raw::Text(text) if self.own.contains(&text.as_str()));
        let before = (0..at).rev().take(LOOKAHEAD);
        let after = (at..self.raws.len()).take(LOOKAHEAD);
        before
            .take_while(|at| !ends(*at))
            .any(|at| own(&self.raws[at]))
            || after
                .take_while(|at| !ends(*at))
                .any(|at| own(&self.raws[at]))
    }

    /// Whether the line that ends at `newline` ends with an annotation, which
    /// belongs to the declaration on the next one.
    fn after_annotation(&self, newline: usize) -> bool {
        let Some(last) = newline.checked_sub(1) else {
            return true;
        };
        let name = match (&self.raws[last], self.groups.partner[last]) {
            (Raw::Symbol("]"), Some(open)) => {
                return self.language == Language::Csharp
                    && (open == 0 || self.raws[open - 1] == Raw::Newline);
            }
            (Raw::Symbol(")"), Some(open)) if open > 0 => open - 1,
            (Raw::Word(_), _) => last,
            _ => return self.language == Language::Java || self.language == Language::Csharp,
        };
        self.is_annotation(name) || matches!(self.language, Language::Java | Language::Csharp)
    }

    fn call(&mut self, at: usize, word: &str, calls: &mut BTreeMap<usize, Arguments>) {
        // `gt=Decimal("0")`
        if self.labelled().is_some() && WRAPPERS.contains(&word) {
            return;
        }
        let name = normalized(word);
        let open = at + 1;
        let clamp = CLAMPS.contains(&name.as_str())
            || (matches!(word, "min" | "max" | "Min" | "Max") && self.computes(at));
        if clamp {
            calls.insert(open, Arguments::Clamp);
            self.label(DEFAULT, Token::Opener);
        } else if self.language == Language::Csharp
            && name == "range"
            && matches!(self.raws.get(open + 1), Some(Raw::Number(_)))
        {
            calls.insert(open, Arguments::Range);
            self.label("minimum", Token::Opener);
        } else if DEFAULT_CALLS.contains(&name.as_str()) {
            self.label(DEFAULT, Token::Opener);
        } else {
            let label = self.annotation(at, word);
            self.label(&label, Token::Opener);
        }
    }

    /// Whether the `min` or `max` at `at` computes a value, as `Math.min(a, b)`
    /// does, and is no validator, as `z.number().min(1)` is.
    fn computes(&self, at: usize) -> bool {
        let before = |back: usize| at.checked_sub(back).map(|at| &self.raws[at]);
        match before(1) {
            Some(Raw::Symbol("." | "::")) => {
                self.language == Language::Rust
                    || matches!(
                        before(2),
                        Some(Raw::Word(
                            "Math" | "math" | "cmp" | "std" | "np" | "Ord" | "MathF"
                        ))
                    )
            }
            Some(Raw::Symbol("@")) => false,
            _ => self.raws[at].is_word("min") || self.raws[at].is_word("max"),
        }
    }

    /// Whether the number at `at` is what a lookup of the element falls back
    /// to, as in `args.get("limit", 10)`.
    fn looked_up(&self, at: usize) -> bool {
        let Some([Raw::Text(key), comma]) = at.checked_sub(2).map(|from| &self.raws[from..at])
        else {
            return false;
        };
        comma.is(",")
            && self.is_own(key)
            && self
                .callee(at)
                .is_some_and(|(_, callee)| meaning(&normalized(callee)).is_none())
    }

    /// Label a number that is all that stands after `||`, `??` or `or`.
    fn fallback(&mut self, at: usize) {
        let compared = matches!(
            self.raws.get(at + 1),
            Some(Raw::Symbol(
                "<" | ">" | "<=" | ">=" | "==" | "===" | "!=" | "!==" | "<=>"
            ))
        );
        if matches!(self.raws.get(at), Some(Raw::Number(_))) && !compared {
            self.label(DEFAULT, Token::Assign);
        }
    }

    /// The keys and rules of a Go struct tag.
    fn tag(&mut self, at: usize, tag: &str) {
        let numeric = at > 0
            && matches!(self.raws[at - 1], Raw::Word(name) if ["int", "uint", "float"]
                .iter()
                .any(|kind| name.starts_with(kind)));
        let mut rest = tag;
        while let Some((key, after)) = rest.split_once(":\"") {
            let end = after
                .match_indices('"')
                .map(|(at, _)| at)
                .find(|at| !after[..*at].ends_with('\\'))
                .unwrap_or(after.len());
            let value = unescaped(Language::Go, &after[..end], false);
            rest = after.get(end + 1..).unwrap_or("").trim_start();
            let key = key.trim();
            match key {
                "enums" | "enum" => self.listed(value.split(','), numeric),
                "validate" | "binding" => {
                    let dives = value.split(',').any(|rule| rule == "dive");
                    let mut dived = false;
                    for rule in value.split([',', '|']) {
                        dived |= rule == "dive";
                        match rule.split_once('=') {
                            Some(("ne" | "excludes" | "excludesall", _)) => {
                                self.out.push(Token::Symbol);
                            }
                            Some((rule @ ("min" | "gte" | "max" | "lte"), value)) => {
                                let least = matches!(rule, "min" | "gte");
                                let label = match (least, dives, dived) {
                                    (true, false, _) => "min",
                                    (false, false, _) => "max",
                                    (true, _, false) => "minitems",
                                    (false, _, false) => "maxitems",
                                    (true, _, true) => "divemin",
                                    (false, _, true) => "divemax",
                                };
                                self.setting(label, value);
                            }
                            Some(("oneof" | "eq" | "oneofci", values)) => {
                                self.listed(words(values).into_iter(), numeric);
                            }
                            Some((rule, value)) => self.setting(rule, value),
                            None => self.out.push(Token::Symbol),
                        }
                    }
                }
                _ => {
                    for (at, part) in value.split(',').enumerate() {
                        match part.split_once('=') {
                            Some((name, value)) if at > 0 || key == "jsonschema" => {
                                self.setting(name, value);
                            }
                            _ if at == 0 => self.setting(key, part),
                            _ => self.out.push(Token::Symbol),
                        }
                    }
                }
            }
            self.out.push(Token::Symbol);
        }
    }

    /// Laravel's `'integer|min:1|max:100'` and `'in:fast,slow'`.
    fn rules(&mut self, text: &str) {
        for rule in text.split('|') {
            match rule.split_once(':') {
                Some(("in", values)) => self.listed(values.split(','), false),
                Some((name @ ("min" | "max" | "gte" | "lte" | "gt" | "lt"), value)) => {
                    self.setting(name, value);
                }
                Some(("between", values)) => {
                    if let Some((least, most)) = values.split_once(',') {
                        self.setting("min", least);
                        self.setting("max", most);
                    }
                }
                _ => {}
            }
        }
    }

    fn listed<'t>(&mut self, values: impl Iterator<Item = &'t str>, numeric: bool) {
        for value in values {
            let token = match canonical_number(value.trim()).filter(|_| numeric) {
                Some(number) => Token::Number(self.ids.number(number)),
                None => Token::Literal(self.ids.text(value.trim())),
            };
            self.out.extend([Token::Symbol, token]);
        }
    }

    fn setting(&mut self, name: &str, value: &str) {
        let bounds = meaning(&normalized(name)).is_some_and(|bounds| !bounds.is_empty());
        let excluded = meaning(&normalized(name)).is_some_and(<[u64]>::is_empty);
        self.label(name, Token::Assign);
        let token = match canonical_number(value).filter(|_| bounds) {
            Some(number) => Token::Number(self.ids.number(number)),
            None if excluded => Token::Symbol,
            None => Token::Literal(self.ids.text(value)),
        };
        self.out.push(token);
    }
}

/// The values of `oneof`, where `'in progress'` is one.
fn words(values: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = values.trim_start();
    while !rest.is_empty() {
        let (word, after) = match rest.strip_prefix('\'') {
            Some(quoted) => quoted.split_once('\'').unwrap_or((quoted, "")),
            None => rest.split_once(' ').unwrap_or((rest, "")),
        };
        out.push(word);
        rest = after.trim_start();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::fragment::Constraint;
    use crate::io::citation_reader::{
        AnchorLanguage, AnchorRules, AnchorTarget, anchor_language, constraint_source,
        strip_comments_in,
    };
    use Bound::{ExclusiveMinimum, MaxItems, MaxLength, Maximum, MinLength, Minimum};

    fn anchors(file: &str, text: &str, names: &[&str], constraint: Constraint) -> bool {
        let target = AnchorTarget::Constraint {
            constraint,
            names: names.iter().map(|name| (*name).to_owned()).collect(),
        };
        let language = anchor_language(std::path::Path::new(file));
        let text = match language {
            AnchorLanguage::Rust | AnchorLanguage::Python => constraint_source(text, language),
            _ => strip_comments_in(text, language),
        };
        let kind = crate::core::evidence::ElementKind::RequestField;
        AnchorRules::empty().matches_in(kind, &target, &text, language)
    }

    fn text(file: &str, source: &str, value: &str) -> bool {
        let value = EnumValue::Text(value.to_owned());
        anchors(file, source, &["kind"], Constraint::Value(value))
    }

    fn bound(file: &str, source: &str, bound: Bound, value: &str) -> bool {
        let value = serde_json::from_str(value).expect("a number");
        anchors(file, source, &["limit"], Constraint::Bound(bound, value))
    }

    #[test]
    fn numbers_have_one_spelling() {
        for same in [
            "1", "1.0", "10e-1", "0x1", "1_u32", "1L", "1.0f", "0.1E1", "+1",
        ] {
            assert_eq!(canonical_number(same).as_deref(), Some("1e0"), "{same}");
        }
        assert_eq!(canonical_number("-0.50").as_deref(), Some("-5e-1"));
        assert_eq!(canonical_number("0.00").as_deref(), Some("0"));
        for no in ["", "-", "x1", "10s", "1.2.3", "."] {
            assert_eq!(canonical_number(no), None, "{no}");
        }
    }

    #[test]
    fn literals_show_their_text_and_nothing_else() {
        assert!(text("a.ts", "type Kind = 'fast' | \"slow\"", "slow"));
        assert!(text("a.py", "kind: Literal[\"a\", \"b\"] = \"a\"", "b"));
        assert!(text("a.py", "FAST = \"Extreme Speed\"", "Extreme Speed"));
        assert!(!text("a.py", "FAST = \"Extreme Speed\"", "FAST"));
        assert!(!text("a.py", "FAST = \"Extreme Speed\"", "Extreme"));
        assert!(!text("a.ts", "const k = `a${b}`", "a${b}"));
        assert!(!text("a.py", "k = f\"a{b}\"", "a{b}"));
        assert!(text("a.go", "const V1 Version = \"1.0\"", "1.0"));
        assert!(text("a.rb", "inclusion: { in: %w[red green] }", "green"));
        assert!(text("a.rb", "KINDS = [:fast, :slow]", "slow"));
        assert!(text("a.py", "K = \"caf\\u00e9\"", "café"));
    }

    #[test]
    fn rust_variants_follow_serde() {
        let all = "#[serde(rename_all = \"snake_case\")]\npub enum Kind { InTransit, Done = 3 }";
        assert!(text("a.rs", all, "in_transit"));
        assert!(text("a.rs", all, "done"));
        assert!(!text("a.rs", all, "InTransit"));
        assert!(!text("a.rs", all, "Kind"));
        assert!(text("a.rs", "InTransit,", "inTransit"));
        assert!(text("a.rs", "InTransit,", "InTransit"));
        assert!(!text(
            "a.rs",
            "#[serde(rename = \"x\")]\nInTransit,",
            "InTransit"
        ));
        assert!(text("a.rs", "#[serde(rename = \"x\")]\nInTransit,", "x"));
        assert!(!text("a.rs", "#[serde(skip)]\nHidden,", "Hidden"));
        assert!(!text("a.rs", "Moved(u8),", "Moved"));
        // The rule of another crate says nothing.
        let sqlx = "#[sqlx(rename_all = \"lowercase\")]\nenum Kind { Fast }";
        assert!(text("a.rs", sqlx, "Fast"));
        // A field is no variant.
        assert!(!text("a.rs", "pub status: Status,", "Status"));
    }

    #[test]
    fn members_of_other_languages() {
        let strings = "class Kind(StrEnum):\n    FAST = auto()";
        assert!(text("a.py", strings, "fast"));
        assert!(!text("a.py", strings, "FAST"));
        assert!(!text(
            "a.py",
            "class Kind(Enum):\n    FAST = auto()",
            "fast"
        ));
        assert!(!text("a.py", "FAST = auto()", "fast"));
        assert!(text("A.java", "enum Kind { FAST, SLOW; int x; }", "SLOW"));
        assert!(!text("A.java", "enum Kind { FAST, SLOW; int x; }", "x"));
        let json_value = "enum Kind { FAST(\"f\"); @JsonValue String v; }";
        assert!(text("A.java", json_value, "f"));
        assert!(!text("A.java", json_value, "FAST"));
        assert!(!text("A.kt", "@SerialName(\"f\") FAST,", "FAST"));
        assert!(text(
            "A.kt",
            "enum class Kind(val v: Int) { FAST(1), SLOW(2) }",
            "SLOW"
        ));
        assert!(text("a.cs", "enum Kind { Active = 1, Gone = 2 }", "Active"));
        assert!(!text(
            "a.cs",
            "[EnumMember(Value = \"gone\")] Gone,",
            "Gone"
        ));
        let swift = "enum Kind: String, Codable { case active, done = \"finished\" }";
        assert!(text("a.swift", swift, "active"));
        assert!(text("a.swift", swift, "finished"));
        assert!(!text("a.swift", swift, "done"));
        assert!(!text("a.swift", "enum Kind: Int { case active }", "active"));
        assert!(!text("a.ts", "enum Kind { Fast, Slow }", "Fast"));
    }

    #[test]
    fn labels_say_what_a_number_is() {
        let query = "limit: Annotated[int, Query(ge=1, le=100)] = 10";
        assert!(bound("a.py", query, Minimum, "1"));
        assert!(bound("a.py", query, Maximum, "100"));
        assert!(!bound("a.py", query, Maximum, "1"));
        assert!(!bound("a.py", query, Maximum, "10"));
        assert!(!bound("a.py", "limit: int = Query(10, gt=0)", Minimum, "0"));
        assert!(bound(
            "a.py",
            "limit: int = Query(10, gt=0)",
            ExclusiveMinimum,
            "0"
        ));
        assert!(!bound(
            "a.py",
            "limit: int = Query(10, gt=0)",
            Maximum,
            "10"
        ));
        assert!(bound("a.py", "x: int = Field(ge=-5)", Minimum, "-5"));
        assert!(bound(
            "a.py",
            "price = Field(ge=Decimal(\"0.01\"))",
            Minimum,
            "0.01"
        ));
        assert!(bound(
            "a.ts",
            "limit: z.number().min(1).max(100).default(20)",
            Maximum,
            "100"
        ));
        assert!(!bound(
            "a.ts",
            "limit: z.number().min(1).default(20)",
            Maximum,
            "20"
        ));
        assert!(bound(
            "a.ts",
            "if (limit < 1 || 100 < limit) fail()",
            Maximum,
            "100"
        ));
        assert!(bound(
            "a.rs",
            "if !(1..=100).contains(&limit) {",
            Maximum,
            "100"
        ));
        assert!(bound(
            "a.rs",
            "#[validate(range(min = 1, max = 100))]",
            Maximum,
            "100"
        ));
        assert!(bound(
            "A.java",
            "@Max(value = 100) int limit",
            Maximum,
            "100"
        ));
        assert!(bound(
            "A.java",
            "@DecimalMin(\"0.01\") BigDecimal x",
            Minimum,
            "0.01"
        ));
        assert!(bound(
            "A.java",
            "@Size(min = 2, max = 9) String s",
            MaxLength,
            "9"
        ));
        assert!(!bound(
            "A.java",
            "@Size(min = 2, max = 9) String s",
            MinLength,
            "9"
        ));
        assert!(bound(
            "a.cs",
            "[Range(1, 100)] public int Limit",
            Maximum,
            "100"
        ));
        assert!(!bound(
            "a.cs",
            "[Range(1, 100)] public int Limit",
            Maximum,
            "1"
        ));
        assert!(bound("a.json", "{\"maximum\": 100}", Maximum, "100"));
        assert!(!bound("a.json", "{\"default\": 100}", Maximum, "100"));
        assert!(!bound("a.php", "['default' => 100]", Maximum, "100"));
        assert!(bound("a.py", "MAX_PAGE = 100", Maximum, "100"));
    }

    #[test]
    fn defaults_and_clamps_are_no_bounds() {
        for (file, source) in [
            ("a.py", "limit: int = 10"),
            ("a.py", "limit = int(args.get(\"limit\", 10))"),
            ("a.py", "limit = args.get(\"limit\") or 10"),
            ("a.py", "def f(size: int = Query(10, alias=\"limit\")):"),
            ("a.ts", "const limit = Number(req.query.limit) || 10"),
            ("a.ts", "limit: number = 10"),
            ("a.ts", "limit?: number = 10"),
            ("a.ts", "Math.min(limit, 10)"),
            ("a.rs", "q.limit.unwrap_or(10)"),
            ("a.rs", "q.limit.min(10)"),
            ("a.rs", "q.limit.clamp(1, 10)"),
            ("a.go", "limit := 10"),
            ("a.kt", "limit?.toInt() ?: 10"),
            ("a.cs", "[FromQuery(Name = \"limit\")] int size = 10"),
            ("a.java", "@RequestParam(\"limit\") int size = 10"),
        ] {
            assert!(!bound(file, source, Maximum, "10"), "{file}: {source}");
        }
    }

    #[test]
    fn an_element_called_max_keeps_its_bound() {
        let max = |source: &str, value: &str| {
            let value = serde_json::from_str(value).expect("a number");
            anchors("a.py", source, &["max"], Constraint::Bound(Maximum, value))
        };
        assert!(max("max: int = Field(max=100)", "100"));
        assert!(!max("max: int = 100", "100"));
        assert!(!max("def f(max=100):", "100"));
    }

    #[test]
    fn go_struct_tags_are_read() {
        let field = "Limit int `json:\"limit,default=20\" validate:\"min=1,max=100,oneof=5 10\"`";
        assert!(bound("a.go", field, Maximum, "100"));
        assert!(!bound("a.go", field, Maximum, "20"));
        assert!(!bound("a.go", field, Maximum, "1"));
        let five = Constraint::Value(EnumValue::Number(5.into()));
        assert!(anchors("a.go", field, &["limit"], five));
        let kind = "Kind string `validate:\"oneof=red 'light blue' 1\"`";
        assert!(text("a.go", kind, "red"));
        assert!(text("a.go", kind, "light blue"));
        assert!(text("a.go", kind, "1"));
        assert!(!text("a.go", kind, "light"));
        assert!(bound(
            "a.go",
            "Tags []string `binding:\"max=5\"`",
            MaxItems,
            "5"
        ));
    }

    #[test]
    fn a_pattern_is_a_whole_literal() {
        let pattern = |file: &str, source: &str| {
            let pattern = Constraint::Pattern("^\\d+/x$".to_owned());
            anchors(file, source, &["id"], pattern)
        };
        assert!(pattern("a.py", "id: str = Field(pattern=r\"^\\d+/x$\")"));
        assert!(pattern("a.rs", "Regex::new(r\"^\\d+/x$\")"));
        assert!(pattern("a.rs", "Regex::new(r#\"^\\d+/x$\"#)"));
        assert!(pattern("a.ts", "z.string().regex(/^\\d+\\/x$/)"));
        assert!(pattern("a.ts", "new RegExp(\"^\\\\d+/x$\")"));
        assert!(pattern("a.go", "regexp.MustCompile(`^\\d+/x$`)"));
        assert!(!pattern("a.py", "Field(pattern=r\"^\\d+/xy$\")"));
    }

    #[test]
    fn strings_and_attributes_are_read_in_full() {
        assert!(text("a.py", "RED = \"#ff0000\"  # not \"blue\"", "#ff0000"));
        assert!(!text("a.py", "RED = \"#ff0000\"  # not \"blue\"", "blue"));
        assert!(text("a.py", "B = 'http://b'", "http://b"));
        assert!(!text("a.py", "\"\"\"fast\"\"\"", "fast"));
        assert!(text("a.rs", "const A: &str = \"a//b\"; // \"c\"", "a//b"));
        assert!(!text("a.rs", "const A: &str = \"a//b\"; // \"c\"", "c"));
        assert!(!text("a.rs", "#[doc = \"fast\"]\nstruct A;", "fast"));
        let inline = "pub enum Kind { #[serde(rename = \"f\")] Fast, SlowOne }";
        assert!(text("a.rs", inline, "f"));
        assert!(!text("a.rs", inline, "Fast"));
        assert!(text("a.rs", "r#Type,", "Type"));
        assert!(bound(
            "a.rs",
            "#[garde(range(min = 1, max = 100))]",
            Minimum,
            "1"
        ));
        assert!(bound(
            "a.rs",
            "#[validate(length(max = 9))]",
            MaxLength,
            "9"
        ));
    }

    #[test]
    fn words_near_a_number_exclude_it() {
        for (file, source, bound_of, value) in [
            ("a.py", "x: float = Field(ge=.5)", Minimum, "5"),
            (
                "a.cs",
                "[StringLength(100, MinimumLength = 6)]",
                MaxLength,
                "6",
            ),
            ("a.cs", "RuleFor(x => x.A).MaximumLength(9)", MinLength, "9"),
            (
                "a.cs",
                "public int Limit { get; set; } = 20;",
                Maximum,
                "20",
            ),
            ("a.py", "limit: int = Query(examples=[50])", Maximum, "50"),
            ("a.py", "DEFAULT_LIMIT = 10", Maximum, "10"),
            ("a.py", "limit = Int(load_default=20)", Maximum, "20"),
            ("a.py", "x: int = Field(le=1024 * 1024)", Maximum, "1024"),
            ("a.py", "raise HTTPException(400)", Maximum, "400"),
            ("a.ts", "const limit = parseInt(x, 10)", Maximum, "10"),
            ("a.ts", "z.number().catch(20)", Maximum, "20"),
            ("a.rs", "(1..100).contains(&limit)", Maximum, "100"),
            ("a.kt", "limit in 1 until 100", Maximum, "100"),
            (
                "A.java",
                "@DecimalMin(value = \"0.0\", inclusive = false)",
                Minimum,
                "0",
            ),
            ("A.java", "@DecimalMin(\"0.0\")", ExclusiveMinimum, "0"),
            (
                "a.go",
                "Tags []string `validate:\"max=5,dive,max=10\"`",
                MaxItems,
                "10",
            ),
        ] {
            assert!(!bound(file, source, bound_of, value), "{file}: {source}");
        }
        for (file, source, bound_of, value) in [
            ("a.py", "x: float = Field(ge=.5)", Minimum, "0.5"),
            (
                "a.cs",
                "[StringLength(100, MinimumLength = 6)]",
                MinLength,
                "6",
            ),
            (
                "a.cs",
                "[StringLength(100, MinimumLength = 6)]",
                MaxLength,
                "100",
            ),
            (
                "a.rs",
                "(1..100).contains(&limit)",
                Bound::ExclusiveMaximum,
                "100",
            ),
            (
                "A.java",
                "@DecimalMin(value = \"0.0\", inclusive = false)",
                ExclusiveMinimum,
                "0",
            ),
            (
                "a.go",
                "Tags []string `validate:\"max=5,dive,max=10\"`",
                MaxItems,
                "5",
            ),
            (
                "a.go",
                "Name string `validate:\"lte=100\"`",
                MaxLength,
                "100",
            ),
            (
                "a.go",
                "N int `description:\"Größe\" validate:\"max=7\"`",
                Maximum,
                "7",
            ),
            (
                "a.go",
                "N int `jsonschema:\"minimum=1,maximum=100\"`",
                Minimum,
                "1",
            ),
            (
                "a.rb",
                "length: { minimum: 2, maximum: 50 }",
                MaxLength,
                "50",
            ),
            (
                "a.php",
                "'limit' => 'integer|min:1|max:100'",
                Maximum,
                "100",
            ),
        ] {
            assert!(bound(file, source, bound_of, value), "{file}: {source}");
        }
    }

    #[test]
    fn values_that_are_not_sent_or_not_allowed() {
        let json_value = "enum class Kind(@JsonValue val v: String) { FAST(\"fast\") }";
        assert!(!text("A.kt", json_value, "FAST"));
        assert!(text("A.kt", json_value, "fast"));
        assert!(!text("a.go", "K string `validate:\"ne=red\"`", "red"));
        assert!(!text("a.go", "K string `default:\"c\"`", "c"));
        assert!(!text("a.py", "K = 'a' 'b'", "a"));
        assert!(text("a.py", "K = 'a' 'b'", "ab"));
        assert!(text("a.py", "class K:\n    A = 'a'\n    'about a'", "a"));
        let own =
            "class K(StrEnum):\n    def _generate_next_value_(n, *a): return n\n    A = auto()";
        assert!(!text("a.py", own, "a"));
        for (file, source) in [
            ("a.rs", "    Fast,\n    Slow,\n}"),
            ("A.java", "    Fast,\n    Slow;\n}"),
            ("a.swift", "case `Slow`"),
            ("a.php", "'kind' => 'in:Fast,Slow'"),
        ] {
            assert!(text(file, source, "Slow"), "{file}: {source}");
        }
    }

    #[test]
    fn flags_change_a_pattern() {
        let pattern = |file: &str, source: &str, pattern: &str| {
            anchors(
                file,
                source,
                &["id"],
                Constraint::Pattern(pattern.to_owned()),
            )
        };
        assert!(!pattern("a.ts", "z.string().regex(/^a$/i)", "^a$"));
        assert!(pattern("a.ts", "z.string().regex(/^a$/u)", "^a$"));
        assert!(!pattern("a.ts", "new RegExp(\"^a$\", \"i\")", "^a$"));
        assert!(!pattern("a.py", "re.compile(r\"^a$\", re.I)", "^a$"));
        assert!(pattern("a.py", "re.match(r\"^a$\", s)", "^a$"));
        assert!(pattern("a.py", "Field(pattern=r\"^#//\\d$\")", "^#//\\d$"));
        assert!(pattern("a.ts", "z.string().regex(/^a\\/b$/)", "^a\\/b$"));
        assert!(pattern("a.php", "'regex' => '/^a$/'", "^a$"));
        assert!(!pattern("a.php", "'regex' => '/^a$/i'", "^a$"));
    }

    #[test]
    fn brackets_below_the_element_keep_their_bounds() {
        for (file, source, bound_of, value) in [
            (
                "a.ts",
                "limit: { type: Number, min: [1, 'small'], max: [100, 'big'] }",
                Minimum,
                "1",
            ),
            (
                "a.ts",
                "limit: { type: Number, min: [1, 'small'], max: [100, 'big'] }",
                Maximum,
                "100",
            ),
            (
                "a.ts",
                "limit: { validate: { len: [2, 10] } }",
                MaxLength,
                "10",
            ),
            (
                "a.ts",
                "limit: { validate: { len: { args: [2, 10] } } }",
                MaxLength,
                "10",
            ),
            (
                "a.ts",
                "limit: { validate: (v) => v >= 1 && v <= 100 }",
                Maximum,
                "100",
            ),
            (
                "a.py",
                "'limit': {'validator': lambda v: v <= 100}",
                Maximum,
                "100",
            ),
            (
                "a.rb",
                "limit: { inclusion: { in: 1..100 } }",
                Maximum,
                "100",
            ),
            (
                "a.php",
                "'limit' => ['type' => 'integer', 'range' => [1, 100]]",
                Maximum,
                "100",
            ),
            (
                "a.py",
                "if not -90 <= limit <= 90: raise ValueError",
                Minimum,
                "-90",
            ),
            ("a.py", "assert -90 <= limit <= 90", Minimum, "-90"),
            ("a.kt", "limit in -90.0..90.0", Minimum, "-90"),
            ("a.kt", "limit !in -90..90", Minimum, "-90"),
        ] {
            assert!(bound(file, source, bound_of, value), "{file}: {source}");
        }
        for (file, source, value) in [
            ("a.py", "limit: int = Query(examples=[50])", "50"),
            (
                "a.py",
                "limit: int = Query(openapi_examples={'a': {'value': 7}})",
                "7",
            ),
            ("a.py", "limit = [50]", "50"),
            ("a.py", "limit = DecimalField(max_digits=5)", "5"),
            ("a.py", "if offset -90 <= limit: pass", "-90"),
        ] {
            assert!(!bound(file, source, Maximum, value), "{file}: {source}");
            assert!(!bound(file, source, Minimum, value), "{file}: {source}");
        }
    }

    #[test]
    fn a_flag_counts_anywhere_in_the_call() {
        let pattern = |file: &str, source: &str| {
            let id = Constraint::Pattern("^a$".to_owned());
            anchors(file, source, &["id"], id)
        };
        for (file, source) in [
            ("a.py", "re.compile(\n    r\"^a$\",\n    re.IGNORECASE,\n)"),
            ("a.py", "    r\"^a$\",\n    re.IGNORECASE,\n)"),
            ("a.py", "re.compile(\n    r\"^a$\",\n    flags=re.I,\n)"),
            ("a.py", "re.match(r\"^a$\", str(x), re.IGNORECASE)"),
            ("a.ts", "new RegExp(\n  \"^a$\",\n  \"i\",\n)"),
            ("a.kt", "Regex(\n  \"^a$\",\n  RegexOption.IGNORE_CASE,\n)"),
            (
                "A.java",
                "Pattern.compile(\n  \"^a$\",\n  Pattern.CASE_INSENSITIVE)",
            ),
            (
                "a.rs",
                "RegexBuilder::new(\"^a$\")\n    .size_limit(9)\n    .case_insensitive(true)",
            ),
            ("a.php", "'id' => 'required|regex:/^a$/i|max:3'"),
        ] {
            assert!(!pattern(file, source), "{file}: {source}");
        }
        for (file, source) in [
            (
                "a.py",
                "re.compile(\n    r\"^a$\",\n)\nre.compile(\"b\", re.I)",
            ),
            ("a.py", "Field(pattern=r\"\"\"^a$\"\"\")"),
            ("a.ts", "z.string().regex(/^a$/, 'mix')"),
            ("a.ts", "new RegExp(\"^a$\", \"u\")"),
            ("a.rs", "RegexBuilder::new(\"^a$\").case_insensitive(false)"),
            ("a.php", "'id' => 'required|regex:/^a$/|max:3'"),
        ] {
            assert!(pattern(file, source), "{file}: {source}");
        }
    }

    #[test]
    fn conditional_attributes_count() {
        let source = "#[cfg_attr(feature = \"x\", derive(Debug), serde(rename = \"f\"))]\nFast,";
        assert!(text("a.rs", source, "f"));
        assert!(!text("a.rs", source, "x"));
        assert!(!text("a.rs", source, "Fast"));
        let wrapped = "#[cfg_attr(\n    feature = \"x\",\n    serde(rename = \"f\")\n)]\nFast,";
        assert!(text("a.rs", wrapped, "f"));
        assert!(!text("a.rs", wrapped, "Fast"));
        assert!(!text(
            "a.rs",
            "#[cfg_attr(feature = \"x\", doc = \"f\")]\nFast,",
            "f"
        ));
        assert!(text(
            "A.kt",
            "import a.b.JsonValue\nenum class K { FAST }",
            "FAST"
        ));
    }

    #[test]
    fn lists_that_clamp_or_default_are_no_bounds() {
        for (file, source, value) in [
            ("a.rb", "limit = [params[:limit].to_i, 100].min", "100"),
            (
                "a.rb",
                "limit = [[params[:limit].to_i, 1].max, 100].min",
                "100",
            ),
            (
                "a.rb",
                "limit = [[params[:limit].to_i, 1].max, 100].min",
                "1",
            ),
            (
                "a.rb",
                "def limit\n  [params[:limit].to_i, 100].min\nend",
                "100",
            ),
            ("a.py", "limit = min([limit, 100])", "100"),
            ("a.py", "limit: list[int] = [10, 20]", "20"),
            ("a.ts", "limit: number[] = [10, 20]", "20"),
            ("a.ts", "limit: { type: Number, default: () => 20 }", "20"),
        ] {
            assert!(!bound(file, source, Maximum, value), "{file}: {source}");
            assert!(!bound(file, source, Minimum, value), "{file}: {source}");
        }
        let source = "limit: { min: [1, 'too small'], max: [100, 'too big'] }";
        assert!(bound("a.ts", source, Minimum, "1"));
        assert!(!bound("a.ts", source, Maximum, "1"));
        assert!(bound("a.ts", source, Maximum, "100"));
        assert!(!bound("a.ts", source, Minimum, "100"));
        let source = "limit: { minlength: [2, 'short'], maxlength: [10, 'long'] }";
        assert!(bound("a.ts", source, MinLength, "2"));
        assert!(!bound("a.ts", source, MaxLength, "2"));
        assert!(!bound("a.ts", source, MinLength, "10"));
        assert!(bound("a.ts", "limit: { len: [2, 10] }", MinLength, "2"));
        assert!(bound("a.ts", "limit: { len: [2, 10] }", MaxLength, "10"));
    }

    #[test]
    fn rules_around_a_pattern_are_read() {
        let pattern = |file: &str, source: &str| {
            let id = Constraint::Pattern("^a$".to_owned());
            anchors(file, source, &["id"], id)
        };
        for (file, source) in [
            ("a.php", "'id' => 'not_regex:/^a$/'"),
            ("a.php", "'id' => ['not_regex:/^a$/']"),
            ("a.ts", "validator.matches(id, \"^a$\", \"i\")"),
            ("a.py", "re.compile(flags=re.I, pattern=r\"^a$\")"),
            ("a.kt", "\"^a$\"\n  .toRegex(RegexOption.IGNORE_CASE)"),
        ] {
            assert!(!pattern(file, source), "{file}: {source}");
        }
        for (file, source) in [
            ("a.php", "'id' => 'regex:/^a$/|mimetypes:image/png'"),
            ("a.php", "'id' => ['required', 'regex:/^a$/']"),
            ("a.ts", "{ pattern: \"^a$\",\n  multiline: true }"),
            ("a.ts", "pattern: \"^a$\",\n  multiline: true"),
            ("a.ts", "match: [/^a$/, \"mix\"]"),
            ("a.kt", "\"^a$\".toRegex()"),
        ] {
            assert!(pattern(file, source), "{file}: {source}");
        }
    }

    #[test]
    fn comments_inside_attributes_do_not_reach_further() {
        let source = "#[cfg_attr(x, serde(rename = \"f\"), // serde(rename = \"z\")\n)]\nFast,";
        assert!(text("a.rs", source, "f"));
        assert!(!text("a.rs", source, "z"));
        let source =
            "#[cfg_attr(x, serde( // )\n rename = \"f\"))]\nFast,\n#[doc = \"late\"]\nSlow,";
        assert!(text("a.rs", source, "f"));
        assert!(text("a.rs", source, "Slow"));
        assert!(!text("a.rs", source, "late"));
        let named = "enum class K(@com.fasterxml.jackson.annotation.JsonValue val v: String) { FAST(\"f\") }";
        assert!(!text("A.kt", named, "FAST"));
    }
}
