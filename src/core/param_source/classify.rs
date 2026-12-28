use crate::core::fragment::ParameterLocation;
use crate::core::param_key::{self, BRACE, Form, PAREN, Pattern, Shape, Token};
use crate::core::route_anchor::LiteralSpan;
use std::collections::BTreeMap;

use super::records::{
    BLOOD_ANNOTATIONS, BLOOD_BINDINGS, BLOOD_READERS, HEADER, PATH, QUERY, Raw, Syntax,
    WRITTEN_OUT, annotations, calls, getters, records,
};
use super::scan::{read, whole_record};

/// A classified token, with texts instead of ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Lexeme<'a> {
    Word(&'a str),
    Literal(&'a str),
    Scope,
    Binder(Vec<&'a str>),
    Opener(u64),
    Closer,
    Comma,
    Stop,
    Symbol,
}

/// What is known of the statement being read in one open group.
#[derive(Debug, Default)]
pub(super) struct Statement<'a> {
    /// The group's opener.
    opener: Option<u64>,
    /// Conditionals that still need their `:`.
    conditionals: usize,
    /// Python lambdas that still need their `:`.
    lambdas: usize,
    /// The first word.
    first: Option<&'a str>,
    /// The names before the `:` of a declaration, which its `=` gives too.
    typed: Option<Vec<&'a str>>,
    /// In the head of an `if`, `while`, `for` or `switch`: whether it has a
    /// binder.
    head: Option<bool>,
    /// Whether the statement has had such a head.
    had_head: bool,
    /// Whether this is the group of Go's `var (`, whose lines are statements
    /// that declare.
    declares: bool,
    /// Where the current value or declaration starts in the output.
    start: usize,
}

impl<'a> Statement<'a> {
    fn new(opener: Option<u64>, start: usize) -> Self {
        Self {
            opener,
            start,
            ..Self::default()
        }
    }

    /// The next statement of this group.
    fn next(&self, start: usize) -> Self {
        Self {
            declares: self.declares,
            ..Self::new(self.opener, start)
        }
    }

    /// Whether statements stand in this group.
    fn holds_statements(&self) -> bool {
        self.declares || matches!(self.opener, None | Some(BRACE))
    }
}

pub(super) const HEADS: [&str; 6] = ["if", "while", "for", "switch", "elsif", "unless"];

/// Words that open a Python block.
pub(super) const PYTHON_BLOCKS: [&str; 15] = [
    "if", "elif", "else", "for", "while", "with", "def", "class", "try", "except", "finally",
    "match", "case", "async", "lambda",
];

pub(super) fn classify<'a>(syntax: Syntax, tokens: &[Raw<'a>]) -> Vec<Lexeme<'a>> {
    let mut out: Vec<Lexeme<'a>> = Vec::with_capacity(tokens.len());
    let mut groups = vec![Statement::new(None, 0)];
    for (at, token) in tokens.iter().enumerate() {
        let len = out.len();
        let Some(group) = groups.last_mut() else {
            break;
        };
        match *token {
            Raw::Word(word) => {
                // Rust's `if a { ... } let b` has no other end of a statement.
                if word == "let" && out.last() == Some(&Lexeme::Closer) {
                    group.first = None;
                    group.had_head = false;
                }
                group.first.get_or_insert(word);
                if HEADS.contains(&word) {
                    group.head = Some(false);
                    group.had_head = true;
                }
                if syntax == Syntax::Python && word == "lambda" {
                    group.lambdas += 1;
                }
                out.push(Lexeme::Word(word));
            }
            Raw::Literal(text) => out.push(Lexeme::Literal(text)),
            Raw::Scope => out.push(Lexeme::Scope),
            Raw::Generic(_) => {}
            Raw::Symbol | Raw::Prefix => out.push(Lexeme::Symbol),
            Raw::Question => {
                group.conditionals += 1;
                out.push(Lexeme::Symbol);
            }
            Raw::Colon => {
                let case = matches!(group.first, Some("case" | "default"));
                if group.conditionals > 0 {
                    group.conditionals -= 1;
                    out.push(Lexeme::Symbol);
                } else if group.lambdas > 0 {
                    group.lambdas -= 1;
                    out.push(Lexeme::Stop);
                } else if case && group.holds_statements()
                    || syntax == Syntax::Python
                        && group.opener.is_none()
                        && group
                            .first
                            .is_some_and(|first| PYTHON_BLOCKS.contains(&first))
                {
                    out.push(Lexeme::Stop);
                    *group = group.next(len + 1);
                } else {
                    let names = match out.last() {
                        Some(Lexeme::Word(name)) => vec![*name],
                        _ => Vec::new(),
                    };
                    group.typed = Some(names.clone());
                    out.push(Lexeme::Binder(names));
                }
            }
            Raw::Assign => {
                let names = group
                    .typed
                    .take()
                    .filter(|names| !names.is_empty())
                    .unwrap_or_else(|| targets(syntax, group, &out));
                if let Some(bound) = &mut group.head {
                    *bound = true;
                }
                out.push(Lexeme::Binder(names));
            }
            Raw::Opener(id) => {
                // let Some(limit) = f() else { ... }
                let otherwise = matches!(syntax, Syntax::Rust | Syntax::Blood)
                    && group.first == Some("let")
                    && !group.had_head
                    && out.last() == Some(&Lexeme::Word("else"));
                if id == BRACE && (group.head.take() == Some(true) || otherwise) {
                    out.push(Lexeme::Stop);
                }
                let declares = syntax == Syntax::Go
                    && id == PAREN
                    && matches!(out.last(), Some(Lexeme::Word("var" | "const")));
                out.push(Lexeme::Opener(id));
                let mut inner = Statement::new(Some(id), out.len());
                inner.declares = declares;
                groups.push(inner);
            }
            Raw::Closer(id) => {
                if groups.len() > 1 {
                    groups.pop();
                }
                out.push(Lexeme::Closer);
                // public int PageSize { get; set; } has no other end.
                let next = tokens[at + 1..].iter().find(|next| **next != Raw::Newline);
                if matches!(syntax, Syntax::Csharp | Syntax::Java)
                    && id == BRACE
                    && matches!(next, Some(Raw::Word(_) | Raw::Prefix))
                    && let Some(group) = groups.last_mut()
                    && group.holds_statements()
                {
                    out.push(Lexeme::Stop);
                    *group = group.next(out.len());
                }
            }
            Raw::Comma => {
                let holds = group.holds_statements();
                out.push(Lexeme::Comma);
                group.typed = None;
                if !holds {
                    *group = group.next(len + 1);
                }
            }
            Raw::Semicolon => {
                out.push(Lexeme::Stop);
                // Go's `if v := f(); v != ""` is still in the head.
                let head = group.head;
                *group = group.next(len + 1);
                group.head = head;
            }
            // Outside brackets no line of Python ends in a comma, so the span
            // starts inside a list.
            Raw::Newline
                if syntax == Syntax::Python
                    && group.opener.is_none()
                    && out.last() == Some(&Lexeme::Comma) =>
            {
                *group = group.next(len);
            }
            Raw::Newline => {
                let counts = if syntax == Syntax::Python {
                    group.opener.is_none()
                } else {
                    group.holds_statements()
                };
                // A multiline Blood struct literal without a trailing comma
                // (`Header {\n  name: "X",\n  value: "1"\n}`) must not emit
                // `Stop` before `}`, or `argumentEnds` / `hasFieldValue` fail.
                let next = tokens[at + 1..]
                    .iter()
                    .find(|token| **token != Raw::Newline);
                let before_brace_close =
                    syntax == Syntax::Blood && next == Some(&Raw::Closer(BRACE));
                if syntax.newline_ends()
                    && counts
                    && !before_brace_close
                    && !continues(syntax, &out, &tokens[at + 1..])
                {
                    out.push(Lexeme::Stop);
                    *group = group.next(len + 1);
                }
            }
        }
    }
    out
}

/// Whether a statement goes on after a line end.
pub(super) fn continues(syntax: Syntax, before: &[Lexeme<'_>], after: &[Raw<'_>]) -> bool {
    let open = matches!(
        before.last(),
        None | Some(
            Lexeme::Scope
                | Lexeme::Binder(_)
                | Lexeme::Opener(_)
                | Lexeme::Comma
                | Lexeme::Stop
                | Lexeme::Symbol
        )
    );
    let next = after.iter().find(|token| **token != Raw::Newline);
    open || match syntax {
        // An operator at the start of a line is a unary one in these.
        Syntax::Python | Syntax::Go => false,
        Syntax::Ruby => next == Some(&Raw::Scope),
        _ => matches!(
            next,
            Some(Raw::Scope | Raw::Question | Raw::Colon | Raw::Symbol)
        ),
    }
}

/// The names that an `=` or `:=` after `out` gives.
pub(super) fn targets<'a>(
    syntax: Syntax,
    group: &Statement<'a>,
    out: &[Lexeme<'a>],
) -> Vec<&'a str> {
    let declaration = &out[group.start.min(out.len())..];
    // var limit, err string = f()
    if syntax == Syntax::Go
        && let Some(mut rest) = match declaration {
            [Lexeme::Word("var" | "const"), rest @ ..] => Some(rest),
            rest => group.declares.then_some(rest),
        }
    {
        let mut names = Vec::new();
        while let [Lexeme::Word(name), after @ ..] = rest {
            names.push(*name);
            match after {
                [Lexeme::Comma, after @ ..] => rest = after,
                _ => break,
            }
        }
        return names;
    }
    match declaration {
        // Some(limit) = f(), Ok(mut limit) = f()
        [before @ .., Lexeme::Closer] if matches!(syntax, Syntax::Rust | Syntax::Blood) => {
            let words = before
                .iter()
                .rev()
                .take_while(|token| matches!(token, Lexeme::Word(_)))
                .count();
            match before.split_at(before.len() - words) {
                ([.., Lexeme::Word(_), Lexeme::Opener(PAREN)], [.., Lexeme::Word(name)]) => {
                    vec![*name]
                }
                _ => Vec::new(),
            }
        }
        [.., Lexeme::Word(last)] => {
            let mut names = vec![*last];
            let lists = matches!(syntax, Syntax::Go | Syntax::Python | Syntax::Ruby);
            if lists && group.holds_statements() {
                let mut rest = &declaration[..declaration.len() - 1];
                while let [before @ .., Lexeme::Word(name), Lexeme::Comma] = rest {
                    names.insert(0, name);
                    rest = before;
                }
                // `f(x), y = ...` and `x.a, y = ...` keep only plain names.
            }
            names
        }
        _ => Vec::new(),
    }
}

/// Ids for texts. Header names that differ in case are equal when `fold` is
/// true. When `fold_words` is false (header setter/reader checks with constant
/// bindings), literal texts are folded and placed in a separate namespace from
/// exact-case identifier words so `g.passcodeHeader` and `cfg.PasscodeHeader`
/// never collapse into a self-cycle.
pub(super) struct Ids {
    ids: BTreeMap<String, u64>,
    fold: bool,
    fold_words: bool,
}

impl Ids {
    pub(super) fn new(fold: bool, fold_words: bool) -> Self {
        Self {
            ids: BTreeMap::new(),
            fold,
            fold_words,
        }
    }

    fn intern(&mut self, key: String) -> u64 {
        let next = self.ids.len() as u64;
        *self.ids.entry(key).or_insert(next)
    }

    pub(super) fn id(&mut self, text: &str) -> u64 {
        if self.fold_words {
            let text = if self.fold {
                text.to_ascii_lowercase()
            } else {
                text.to_owned()
            };
            self.intern(text)
        } else {
            self.literal_id(text)
        }
    }

    pub(super) fn literal_id(&mut self, text: &str) -> u64 {
        let text = if self.fold {
            text.to_ascii_lowercase()
        } else {
            text.to_owned()
        };
        if self.fold_words {
            self.intern(text)
        } else {
            self.intern(format!("l:{text}"))
        }
    }

    pub(super) fn word_id(&mut self, text: &str) -> u64 {
        if self.fold_words {
            self.id(text)
        } else {
            self.intern(format!("w:{text}"))
        }
    }

    pub(super) fn token(&mut self, lexeme: &Lexeme<'_>) -> Token {
        match lexeme {
            Lexeme::Word(text) => Token::Word(self.word_id(text)),
            Lexeme::Literal(text) => Token::Literal {
                text: self.literal_id(text),
                stem: text
                    .strip_suffix('=')
                    .filter(|stem| !stem.is_empty())
                    .map(|stem| self.literal_id(stem)),
            },
            Lexeme::Scope => Token::Scope,
            Lexeme::Binder(names) => {
                Token::Binder(names.iter().map(|name| self.word_id(name)).collect())
            }
            Lexeme::Opener(id) => Token::Opener(*id),
            Lexeme::Closer => Token::Closer,
            Lexeme::Comma => Token::Comma,
            Lexeme::Stop => Token::Stop,
            Lexeme::Symbol => Token::Symbol,
        }
    }

    pub(super) fn opening(&mut self, opening: &str) -> Vec<Pattern> {
        opening
            .split(' ')
            .map(|part| {
                Pattern::Token(match part {
                    "_" => return Pattern::AnyWord,
                    "." => Token::Scope,
                    "(" => Token::Opener(PAREN),
                    ")" => Token::Closer,
                    "{" => Token::Opener(BRACE),
                    "," => Token::Comma,
                    "@" => Token::Symbol,
                    word => Token::Word(self.word_id(word)),
                })
            })
            .collect()
    }
}

/// Variables that hold a record, with its locations.
pub(super) fn record_variables<'a>(
    syntax: Syntax,
    tokens: &[Raw<'a>],
) -> Vec<(&'a str, &'static [ParameterLocation])> {
    let mut found = Vec::new();
    for at in 0..tokens.len() {
        match &tokens[at..] {
            [Raw::Word(name), Raw::Assign, value @ ..] => {
                if let Some((record, _)) = whole_record(syntax, value) {
                    found.push((*name, record.locations));
                }
            }
            // Query(params): Query<HashMap<String, String>>
            [
                Raw::Word(extractor),
                Raw::Opener(PAREN),
                Raw::Word(name),
                Raw::Closer(PAREN),
                Raw::Colon,
                rest @ ..,
            ] if syntax == Syntax::Rust => {
                let map = rest.iter().take(8).find_map(|token| match token {
                    Raw::Generic(inner) => {
                        Some(inner.contains("HashMap<") || inner.contains("BTreeMap<"))
                    }
                    _ => None,
                });
                match *extractor {
                    "Query" if map == Some(true) => found.push((*name, QUERY)),
                    "Path" if map == Some(true) => found.push((*name, PATH)),
                    _ => {}
                }
            }
            // headers: HeaderMap
            [Raw::Word(name), Raw::Colon, rest @ ..] if syntax == Syntax::Rust => {
                let map = rest
                    .iter()
                    .take_while(|token| matches!(token, Raw::Word(_) | Raw::Scope | Raw::Symbol))
                    .any(|token| *token == Raw::Word("HeaderMap"));
                if map {
                    found.push((*name, HEADER));
                }
            }
            _ => {}
        }
    }
    found
}

pub(super) fn forms(syntax: Syntax, tokens: &[Raw<'_>], ids: &mut Ids) -> Vec<Form> {
    let mut forms = Vec::new();
    let mut add = |opening: Vec<Pattern>, shape, locations: &[ParameterLocation], annotates| {
        for location in locations {
            forms.push(Form {
                opening: opening.clone(),
                shape,
                location: *location as u64,
                annotates,
            });
        }
    };
    let variables = record_variables(syntax, tokens);
    let held = variables
        .iter()
        .map(|(name, locations)| (*name, *locations))
        .chain(
            records(syntax)
                .iter()
                .map(|record| (record.opening, record.locations)),
        );
    for (opening, locations) in held {
        add(ids.opening(opening), Shape::Record, locations, false);
        for getter in getters(syntax) {
            let call = ids.opening(&format!("{opening} . {getter} ("));
            add(call, Shape::Argument, locations, false);
        }
    }
    for call in calls(syntax) {
        add(
            ids.opening(call.opening),
            Shape::Argument,
            call.locations,
            false,
        );
    }
    if syntax == Syntax::Rust {
        let call = ids.opening(". strip_prefix (");
        add(call, Shape::Stem, QUERY, false);
    }
    if syntax == Syntax::Blood {
        for reader in BLOOD_READERS {
            let call = ids.opening(&format!("{WRITTEN_OUT} {}", reader.path));
            add(call, Shape::Argument, reader.locations, false);
        }
        for binding in BLOOD_BINDINGS {
            let call = ids.opening(&format!("@{}", binding.opening));
            add(call, Shape::Argument, binding.locations, false);
        }
        for (annotation, label) in BLOOD_ANNOTATIONS {
            let opening = ids.opening(&format!("@ {}", annotation.opening));
            let shape = Shape::Labelled(ids.word_id(label));
            add(opening, shape, annotation.locations, true);
        }
    }
    let (names, labels) = annotations(syntax);
    for name in names {
        let python = syntax == Syntax::Python;
        let opening = if python {
            ids.opening(&format!("{} (", name.opening))
        } else {
            ids.opening(&format!("@ {} (", name.opening))
        };
        if !python {
            add(opening.clone(), Shape::Argument, name.locations, true);
        }
        for label in labels {
            let shape = Shape::Labelled(ids.word_id(label));
            add(opening.clone(), shape, name.locations, !python);
        }
    }
    forms
}

/// Whether comment-stripped `text` anchors a parameter called `name`.
/// `identifier` is the answer of the older rule, given on the same text.
#[must_use]
pub fn anchors(
    syntax: Syntax,
    text: &str,
    literals: &[LiteralSpan],
    name: &str,
    location: ParameterLocation,
    identifier: bool,
) -> bool {
    let raw = read(syntax, text, literals);
    let fold = location == ParameterLocation::Header;
    let mut ids = Ids::new(fold, true);
    let forms = forms(syntax, &raw, &mut ids);
    let tokens: Vec<Token> = classify(syntax, &raw)
        .iter()
        .map(|lexeme| ids.token(lexeme))
        .collect();
    param_key::anchors(&forms, location as u64, ids.id(name), identifier, &tokens)
}
