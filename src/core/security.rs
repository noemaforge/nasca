//! Which elements of a contract look sensitive (issue #145).
//!
//! Mirrors `formal/NascaProofs/Security.lean`. A classification is a guess from
//! a name or a format: it is never evidence and gates nothing. Reading the
//! contract and the overrides file ([`crate::security_review`]) is outside the
//! model.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Upper,
    Lower,
    Digit,
    Separator,
}

/// ASCII only: every other character counts as a lowercase letter.
fn class_of(c: char) -> CharClass {
    if c.is_ascii_uppercase() {
        CharClass::Upper
    } else if c.is_ascii_digit() {
        CharClass::Digit
    } else if c.is_ascii_lowercase() || !c.is_ascii() {
        CharClass::Lower
    } else {
        CharClass::Separator
    }
}

/// Whether a new word starts at a character of class `cur` that follows one of
/// class `prev` and comes before `next`. `HTTPServer` is `http server`.
fn starts_word(prev: CharClass, cur: CharClass, next: Option<CharClass>) -> bool {
    match (prev, cur) {
        (CharClass::Upper, CharClass::Upper) => next == Some(CharClass::Lower),
        (CharClass::Upper | CharClass::Lower, CharClass::Lower)
        | (CharClass::Digit, CharClass::Digit) => false,
        _ => true,
    }
}

/// The words of a name in lowercase: those of `accessToken`, `access_token` and
/// `ACCESS-TOKEN` are the same.
#[must_use]
pub fn words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut prev = CharClass::Separator;
    let mut rest = name.chars().peekable();
    while let Some(c) = rest.next() {
        let cur = class_of(c);
        if (cur == CharClass::Separator
            || starts_word(prev, cur, rest.peek().copied().map(class_of)))
            && !word.is_empty()
        {
            words.push(std::mem::take(&mut word));
        }
        if cur != CharClass::Separator {
            word.push(c.to_ascii_lowercase());
        }
        prev = cur;
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// What a sensitive element seems to hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    /// Something that gives access: a password, a token, a key.
    Secret,
    /// Payment and bank data, income.
    Financial,
    /// Health data.
    Health,
    /// Data about a person.
    Pii,
}

impl Category {
    /// Stable spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Secret => "secret",
            Self::Financial => "financial",
            Self::Health => "health",
            Self::Pii => "pii",
        }
    }
}

/// How sure a classification is. The order is that of the variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    /// A guess.
    Low,
    /// Likely.
    Medium,
    /// The name or the format says it.
    High,
}

impl Confidence {
    /// Stable spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    /// One step less sure.
    const fn lowered(self) -> Self {
        match self {
            Self::High => Self::Medium,
            Self::Medium | Self::Low => Self::Low,
        }
    }
}

/// One rule of the dictionary.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Unique name of the rule.
    pub id: String,
    /// What a match is.
    pub category: Category,
    /// How sure a match at the end of the name is.
    pub confidence: Confidence,
    /// Spellings without separators: `apikey` is also `api_key` and `ApiKey`.
    #[serde(default)]
    pub names: Vec<String>,
    /// Names that also count at the end of a longer word, as in `accesstoken`.
    #[serde(default)]
    pub stems: Vec<String>,
    /// Spellings that this rule is not about, such as `pagetoken`.
    #[serde(default)]
    pub except: Vec<String>,
    /// Values of the schema keyword `format`.
    #[serde(default)]
    pub formats: Vec<String>,
    /// Whether a type, a status or a yes or no already tells what is sensitive,
    /// as in `diagnosis_type`. Benign last words and booleans then clear
    /// nothing.
    #[serde(default)]
    pub always: bool,
}

/// The names and formats that look sensitive.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dictionary {
    /// Version of the data.
    pub version: String,
    /// Last words that make a name about something else: `token_count`.
    pub benign_heads: Vec<String>,
    /// Names that say nothing by themselves: `Token.value` is a token.
    pub carriers: Vec<String>,
    /// The rules. Of two equally sure ones the first is named.
    pub rules: Vec<Rule>,
}

/// The type of an element, as far as it matters here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Anything but the others.
    Text,
    /// An integer or a number.
    Number,
    /// A boolean.
    Flag,
}

/// An element of the contract that carries data. `C` is its citation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element<C> {
    /// Canonical pointer.
    pub pointer: String,
    /// The words of everything that the element is directly a member of.
    pub owners: Vec<Vec<String>>,
    /// The words of its name; none for an array item.
    pub name: Vec<String>,
    /// Its type.
    pub kind: Kind,
    /// Its schema keyword `format`.
    pub format: Option<String>,
    /// Where the source declares it.
    pub citation: Option<C>,
}

/// The words left after the ones that spell `target`, from the first word on.
fn after_run<'a>(mut target: &str, words: &'a [String]) -> Option<&'a [String]> {
    for (index, word) in words.iter().enumerate() {
        if word == target {
            return Some(&words[index + 1..]);
        }
        target = target.strip_prefix(word.as_str())?;
    }
    None
}

/// How many words of the element's own name are left after each run that spells
/// `target`. A run may begin in the owner, as in `card.number`, but it ends in
/// the name.
fn runs(target: &str, path: &[String], name: usize) -> impl Iterator<Item = usize> {
    (0..path.len())
        .filter_map(move |start| after_run(target, &path[start..]))
        .map(<[String]>::len)
        .filter(move |rest| *rest < name)
}

/// How many words are left after each one that is longer than `stem` and ends in
/// it.
fn glued(stem: &str, name: &[String]) -> impl Iterator<Item = usize> {
    name.iter()
        .enumerate()
        .filter(move |(_, word)| *word != stem && word.ends_with(stem))
        .map(|(index, _)| name.len() - index - 1)
}

/// The spellings and their plurals, all spellings first.
fn with_plurals(targets: &[String]) -> Vec<String> {
    let mut all = targets.to_vec();
    for target in targets {
        all.push(format!("{target}s"));
        if ["s", "x", "z", "ch", "sh"]
            .iter()
            .any(|end| target.ends_with(end))
        {
            all.push(format!("{target}es"));
        }
        if let Some(stem) = target.strip_suffix('y') {
            all.push(format!("{stem}ies"));
        }
    }
    all
}

/// The words that are left after each match of a name or a stem.
fn ends(names: &[String], stems: &[String], path: &[String], own: usize) -> Vec<usize> {
    let name = &path[path.len() - own..];
    names
        .iter()
        .flat_map(|target| runs(target, path, own))
        .chain(stems.iter().flat_map(|stem| glued(stem, name)))
        .collect()
}

/// The spellings of a rule for one type of element.
struct Forms {
    names: Vec<String>,
    stems: Vec<String>,
    except: Vec<String>,
}

impl Forms {
    /// A number is never several passwords: `prompt_tokens` counts them.
    fn of(rule: &Rule, kind: Kind) -> Self {
        let forms = |targets: &[String]| {
            if kind == Kind::Number {
                targets.to_vec()
            } else {
                with_plurals(targets)
            }
        };
        Self {
            names: forms(&rule.names),
            stems: forms(&rule.stems),
            except: with_plurals(&rule.except),
        }
    }

    /// The matches of the rule that none of its exceptions ends at.
    fn name_ends(&self, path: &[String], own: usize) -> Vec<usize> {
        let mut found = ends(&self.names, &self.stems, path, own);
        if !found.is_empty() {
            let excused = ends(&self.except, &self.except, path, own);
            found.retain(|rest| !excused.contains(rest));
        }
        found
    }
}

/// How sure a match makes us that leaves the words `rest`. At the end of the
/// name, but for a number as in `cvv2`, as sure as the rule is. Before another
/// word less so, and not at all when the last word is a benign one.
fn run_confidence(dict: &Dictionary, rule: &Rule, rest: &[String]) -> Option<Confidence> {
    let is_number = |word: &String| word.bytes().all(|byte| byte.is_ascii_digit());
    match rest.iter().rev().find(|word| !is_number(word)) {
        None => Some(rule.confidence),
        Some(last) if !rule.always && dict.benign_heads.contains(last) => None,
        Some(_) => Some(rule.confidence.lowered()),
    }
}

/// One of a plural: `cards.number` is a card number.
fn singular(word: &str) -> String {
    if let Some(stem) = word.strip_suffix("ies") {
        format!("{stem}y")
    } else if word.ends_with("sses") {
        word[..word.len() - 2].to_owned()
    } else if word.ends_with("ss") {
        word.to_owned()
    } else {
        word.strip_suffix('s').unwrap_or(word).to_owned()
    }
}

/// The names to try: all the words, and how many of them, from the end, are the
/// name's own. A carrier is also named by its owner.
fn readings<C>(dict: &Dictionary, element: &Element<C>) -> Vec<(Vec<String>, usize)> {
    let mut owners = Vec::new();
    for owner in &element.owners {
        owners.push(owner.clone());
        let mut one = owner.clone();
        if let Some(last) = one.last_mut() {
            *last = singular(last);
        }
        if one != *owner {
            owners.push(one);
        }
    }
    if owners.is_empty() {
        owners.push(Vec::new());
    }
    let carrier =
        !element.name.is_empty() && element.name.iter().all(|word| dict.carriers.contains(word));
    let mut readings = Vec::new();
    for owner in owners {
        let by_owner = carrier.then(|| (owner.clone(), owner.len()));
        let mut path = owner;
        path.extend(element.name.iter().cloned());
        readings.push((path, element.name.len()));
        readings.extend(by_owner);
    }
    readings
}

/// What a classification rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Basis {
    /// The words of the name.
    Name,
    /// The schema keyword `format`.
    Format,
}

/// What the dictionary says about an element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Classification {
    /// Id of the rule.
    pub rule: String,
    /// What the element seems to hold.
    pub category: Category,
    /// How sure that is.
    pub confidence: Confidence,
    /// What matched.
    pub basis: Basis,
}

/// Offer everything that one rule says of an element, format first. A boolean
/// says something about a secret, as in `password_required`; it does not hold
/// one.
fn candidates<C>(
    dict: &Dictionary,
    rule: &Rule,
    element: &Element<C>,
    readings: &[(Vec<String>, usize)],
    mut offer: impl FnMut(Confidence, Basis),
) {
    if element.kind == Kind::Flag && !rule.always {
        return;
    }
    if let Some(format) = &element.format
        && rule.formats.contains(format)
    {
        offer(rule.confidence, Basis::Format);
    }
    let forms = Forms::of(rule, element.kind);
    for (path, own) in readings {
        for rest in forms.name_ends(path, *own) {
            if let Some(confidence) = run_confidence(dict, rule, &path[path.len() - rest..]) {
                offer(confidence, Basis::Name);
            }
        }
    }
}

/// What the dictionary says: the surest candidate, and of equals the first.
#[must_use]
pub fn classify<C>(dict: &Dictionary, element: &Element<C>) -> Option<Classification> {
    let readings = readings(dict, element);
    let mut best: Option<Classification> = None;
    for rule in &dict.rules {
        candidates(dict, rule, element, &readings, |confidence, basis| {
            if best
                .as_ref()
                .is_none_or(|best| best.confidence < confidence)
            {
                best = Some(Classification {
                    rule: rule.id.clone(),
                    category: rule.category,
                    confidence,
                    basis,
                });
            }
        });
    }
    best
}

/// Which elements an override is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Selector {
    /// One element.
    Pointer(String),
    /// Every element with this name, however it is spelled.
    Name(String),
}

/// The words of a name without separators.
#[must_use]
pub fn spelling(name: &str) -> String {
    words(name).concat()
}

impl Selector {
    fn selects(&self, pointer: &str, name: &[String]) -> bool {
        match self {
            Self::Pointer(own) => own == pointer,
            Self::Name(own) => !name.is_empty() && name.concat() == spelling(own),
        }
    }
}

/// What a person decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// The element is not sensitive.
    NotSensitive,
    /// The element is sensitive.
    Sensitive {
        /// What it holds.
        category: Category,
        /// How sure that is.
        confidence: Confidence,
    },
}

/// A person's decision, which wins over the dictionary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Override {
    /// The elements that it is about.
    pub selector: Selector,
    /// The decision.
    pub decision: Decision,
}

/// The override that applies to the element at `pointer` with these words as its
/// name: one for the element itself before one for its name, and the first of
/// several.
#[must_use]
pub fn override_for<'a>(
    overrides: &'a [Override],
    pointer: &str,
    name: &[String],
) -> Option<&'a Override> {
    let find = |by_pointer: bool| {
        overrides.iter().find(|entry| {
            matches!(entry.selector, Selector::Pointer(_)) == by_pointer
                && entry.selector.selects(pointer, name)
        })
    };
    find(true).or_else(|| find(false))
}

/// What is said about an element, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// The outcome; `None` is not sensitive.
    pub outcome: Option<(Category, Confidence)>,
    /// What the dictionary says, also when it was overridden.
    pub dictionary: Option<Classification>,
    /// The override that was applied.
    pub applied: Option<Override>,
}

/// The dictionary and the overrides for one element.
#[must_use]
pub fn judge<C>(dict: &Dictionary, overrides: &[Override], element: &Element<C>) -> Verdict {
    let dictionary = classify(dict, element);
    let applied = override_for(overrides, &element.pointer, &element.name).cloned();
    let outcome = match &applied {
        Some(entry) => match entry.decision {
            Decision::NotSensitive => None,
            Decision::Sensitive {
                category,
                confidence,
            } => Some((category, confidence)),
        },
        None => dictionary
            .as_ref()
            .map(|found| (found.category, found.confidence)),
    };
    Verdict {
        outcome,
        dictionary,
        applied,
    }
}

/// An element with what is said about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Canonical pointer.
    pub pointer: String,
    /// What is said about it.
    pub verdict: Verdict,
}

/// A sensitive element and where the source declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding<C> {
    /// The element.
    pub entry: Entry,
    /// Its citation.
    pub citation: C,
}

/// Everything that the review says about a contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review<C> {
    /// Sensitive elements with a citation.
    pub findings: Vec<Finding<C>>,
    /// Sensitive elements without one.
    pub uncited: Vec<Entry>,
    /// Elements that an override made, or kept, not sensitive.
    pub dismissed: Vec<Entry>,
    /// Overrides that applied to no element.
    pub unused: Vec<Override>,
}

/// Judge every element.
#[must_use]
pub fn review<C>(
    dict: &Dictionary,
    overrides: &[Override],
    elements: Vec<Element<C>>,
) -> Review<C> {
    let mut review = Review {
        findings: Vec::new(),
        uncited: Vec::new(),
        dismissed: Vec::new(),
        unused: overrides.to_vec(),
    };
    for element in elements {
        let verdict = judge(dict, overrides, &element);
        if let Some(applied) = &verdict.applied {
            review.unused.retain(|entry| entry != applied);
        }
        let sensitive = verdict.outcome.is_some();
        let overridden = verdict.applied.is_some();
        let entry = Entry {
            pointer: element.pointer,
            verdict,
        };
        match element.citation {
            Some(citation) if sensitive => review.findings.push(Finding { entry, citation }),
            None if sensitive => review.uncited.push(entry),
            _ if overridden => review.dismissed.push(entry),
            _ => {}
        }
    }
    review
}

#[cfg(test)]
pub(crate) mod oracle {
    //! What the replay of the oracle vectors needs of the private parts.

    /// The words left of `name` after each run that spells `target`.
    pub(crate) fn runs(target: &str, owner: &[String], name: &[String]) -> Vec<Vec<String>> {
        let path = [owner, name].concat();
        super::runs(target, &path, name.len())
            .map(|rest| path[path.len() - rest..].to_vec())
            .collect()
    }

    pub(crate) fn singular(word: &str) -> String {
        super::singular(word)
    }
}
