use std::collections::BTreeMap;

use super::anchors::{Language, RENAMES};
use super::scan::{Groups, LOOKAHEAD, Raw};

/// The enum members of a span: the texts that each can be sent as, empty where
/// the name says nothing.
#[derive(Default)]
pub(super) struct Members {
    pub(super) texts: BTreeMap<usize, Vec<String>>,
    pub(super) renamed: Vec<usize>,
}

pub(super) struct Item {
    name: usize,
    attributes: Vec<(usize, usize)>,
    payload: bool,
}

impl Members {
    pub(super) fn new(language: Language, raws: &[Raw<'_>], groups: &Groups) -> Self {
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
pub(super) fn items(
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

pub(super) const SERDE_RULES: [&str; 8] = [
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
pub(super) fn rename_rules(
    raws: &[Raw<'_>],
    groups: &Groups,
    keyword: usize,
) -> Option<Vec<String>> {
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
