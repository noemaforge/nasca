use crate::core::constraint;
use crate::core::fragment::{Bound, EnumValue};
use crate::core::route_anchor::LiteralSpan;
use std::collections::{BTreeMap, HashMap};

use super::lexer::tokens;
use super::scan::{Groups, Raw, canonical_number, scan};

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
pub(super) fn php_pattern(text: &str) -> Option<&str> {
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
pub(super) const FLAGS: [&str; 8] = [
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
pub(super) fn has_flag(raws: &[Raw<'_>], groups: &Groups, at: usize) -> bool {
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
pub(super) fn changes_matches(flags: &str) -> bool {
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
pub(super) struct Ids {
    ids: HashMap<(u8, String), u64>,
    pub(super) meanings: BTreeMap<u64, &'static [u64]>,
}

impl Ids {
    fn id(&mut self, kind: u8, text: String) -> u64 {
        let next = self.ids.len() as u64;
        *self.ids.entry((kind, text)).or_insert(next)
    }

    pub(super) fn text(&mut self, text: &str) -> u64 {
        self.id(0, text.to_owned())
    }

    pub(super) fn number(&mut self, canonical: String) -> u64 {
        self.id(1, canonical)
    }

    pub(super) fn label(&mut self, name: &str) -> u64 {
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
pub(super) fn normalized(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub(super) const MIN: u64 = Bound::Minimum as u64;
pub(super) const MAX: u64 = Bound::Maximum as u64;
pub(super) const ABOVE: u64 = Bound::ExclusiveMinimum as u64;
pub(super) const BELOW: u64 = Bound::ExclusiveMaximum as u64;
pub(super) const MIN_LENGTH: u64 = Bound::MinLength as u64;
pub(super) const MAX_LENGTH: u64 = Bound::MaxLength as u64;
pub(super) const MIN_ITEMS: u64 = Bound::MinItems as u64;
pub(super) const MAX_ITEMS: u64 = Bound::MaxItems as u64;

/// The label of a number that is no bound.
pub(super) const DEFAULT: &str = "default";

/// The bounds that a [`normalized`] label can mean, or `None` for a label that
/// can mean any of them.
pub(super) fn meaning(label: &str) -> Option<&'static [u64]> {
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
pub(super) const DEFAULT_CALLS: [&str; 17] = [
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
pub(super) const CLAMPS: [&str; 10] = [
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
pub(super) const WRAPPERS: [&str; 9] = [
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
pub(super) const RENAMES: [&str; 8] = [
    "SerialName",
    "JsonProperty",
    "SerializedName",
    "Json",
    "EnumMember",
    "JsonStringEnumMemberName",
    "JsonPropertyName",
    "XmlEnumValue",
];
