use crate::core::constraint::Token;
use crate::core::route_anchor::LiteralSpan;
use std::collections::BTreeMap;

use super::anchors::{
    CLAMPS, DEFAULT, DEFAULT_CALLS, Ids, Language, WRAPPERS, meaning, normalized,
};
use super::members::Members;
use super::scan::{Groups, LOOKAHEAD, Raw, canonical_number, scan, unescaped};

pub(super) fn tokens(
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
pub(super) enum Arguments {
    /// No number is a bound.
    Clamp,
    /// The first is a minimum and the second a maximum.
    Range,
}

pub(super) struct Lexer<'a, 'b> {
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
pub(super) fn words(values: &str) -> Vec<&str> {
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
