//! Comment and string rules for files without a dedicated lexer.
//!
//! Mirrors `formal/NascaProofs/Lexical.lean` rule for rule. Rust,
//! JavaScript/TypeScript, Go and Python have their own lexers in
//! `io::citation_reader`; every other file is scanned with the rules of its
//! language [`Family`], chosen from the file extension ([`family_of`]).
//!
//! [`scan_text`] blanks comments and triple-quoted text. Two properties
//! matter to the citation gate, and both are proved in the model:
//!
//! - an ordinary quoted string opens only when it closes on the same line, so
//!   an apostrophe or quote can never change how a later line is read;
//! - a line-comment marker cuts the line even inside an ordinary string, so
//!   commented text never survives as code (fail closed).
//!
//! [`string_spans`] finds the string literals left in already scanned text;
//! it is not part of the model.

/// What a single quote means in a family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuoteMode {
    /// `'...'` is a string that closes on the same line.
    String,
    /// `'x'` or an escaped character; any other `'` is an ordinary character.
    Character,
    /// `'` is always an ordinary character.
    None,
}

/// A block comment's delimiters and whether it nests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockRule {
    /// Opening delimiter.
    pub opener: &'static str,
    /// Closing delimiter.
    pub closer: &'static str,
    /// Whether an opener inside the comment needs its own closer.
    pub nested: bool,
}

/// Comment and quote rules of one family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rules {
    /// Line-comment markers.
    pub line_markers: &'static [&'static str],
    /// Block comment, if the family has one.
    pub block: Option<BlockRule>,
    /// Whether `"""` (and `'''` where `'` quotes strings) spans lines.
    pub triple: bool,
    /// What a single quote means.
    pub single: QuoteMode,
}

/// Language families that share comment and quote rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    /// Java, C, C++, C#: `//`, `/* */`, `'x'`.
    CLike,
    /// Kotlin, Scala, Swift: as [`Self::CLike`] with nested block comments.
    CNested,
    /// Dart, Groovy, protobuf, CSS, JSON: as [`Self::CLike`] with `'...'` strings.
    CQuoted,
    /// Zig, Gleam, Blood: `//` only.
    SlashLine,
    /// PHP: `//`, `#`, `/* */`.
    Php,
    /// Elixir, shell, YAML, TOML, Perl, R, Markdown: `#`.
    Hash,
    /// Ruby: `#`, `=begin`/`=end`.
    Ruby,
    /// Erlang: `%`.
    Erlang,
    /// Haskell, Elm, PureScript: `--`, `{- -}`.
    Haskell,
    /// Lua: `--`, `--[[ ]]`.
    Lua,
    /// SQL: `--`, `/* */`.
    Sql,
    /// Clojure and other Lisps: `;`, `#| |#`.
    Lisp,
    /// OCaml: `(* *)`.
    Ocaml,
    /// F#: `//`, `(* *)`.
    Fsharp,
    /// HTML and XML: `<!-- -->`.
    Markup,
    /// Any other file: `//`, `#`, `/* */`.
    Fallback,
}

const fn slash_block(nested: bool) -> Option<BlockRule> {
    Some(BlockRule {
        opener: "/*",
        closer: "*/",
        nested,
    })
}

const fn block(opener: &'static str, closer: &'static str, nested: bool) -> Option<BlockRule> {
    Some(BlockRule {
        opener,
        closer,
        nested,
    })
}

/// The comment and quote rules of `family`.
#[must_use]
pub const fn rules_of(family: Family) -> Rules {
    let (line_markers, block, triple, single): (&'static [&'static str], _, _, _) = match family {
        Family::CLike => (&["//"], slash_block(false), true, QuoteMode::Character),
        Family::CNested => (&["//"], slash_block(true), true, QuoteMode::Character),
        Family::CQuoted => (&["//"], slash_block(false), true, QuoteMode::String),
        Family::SlashLine => (&["//"], None, false, QuoteMode::Character),
        Family::Php => (&["//", "#"], slash_block(false), false, QuoteMode::String),
        Family::Hash => (&["#"], None, true, QuoteMode::String),
        Family::Ruby => (
            &["#"],
            block("=begin", "=end", false),
            false,
            QuoteMode::String,
        ),
        Family::Erlang => (&["%"], None, true, QuoteMode::String),
        Family::Haskell => (
            &["--"],
            block("{-", "-}", true),
            false,
            QuoteMode::Character,
        ),
        Family::Lua => (
            &["--"],
            block("--[[", "]]", false),
            false,
            QuoteMode::String,
        ),
        Family::Sql => (&["--"], slash_block(false), false, QuoteMode::String),
        Family::Lisp => (&[";"], block("#|", "|#", true), false, QuoteMode::None),
        Family::Ocaml => (&[], block("(*", "*)", true), false, QuoteMode::Character),
        Family::Fsharp => (&["//"], block("(*", "*)", true), true, QuoteMode::Character),
        Family::Markup => (&[], block("<!--", "-->", false), false, QuoteMode::None),
        Family::Fallback => (&["//", "#"], slash_block(false), true, QuoteMode::String),
    };
    Rules {
        line_markers,
        block,
        triple,
        single,
    }
}

/// The family of a lower-case file extension. Files without an extension and
/// unlisted extensions use [`Family::Fallback`].
#[must_use]
pub fn family_of(extension: Option<&str>) -> Family {
    match extension.unwrap_or_default() {
        "java" | "c" | "h" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" | "cs" | "d" | "v" => {
            Family::CLike
        }
        "kt" | "kts" | "scala" | "sc" | "swift" => Family::CNested,
        "dart" | "groovy" | "gradle" | "proto" | "css" | "scss" | "less" | "json" | "jsonc"
        | "json5" => Family::CQuoted,
        "zig" | "gleam" | "blood" => Family::SlashLine,
        "php" => Family::Php,
        "ex" | "exs" | "sh" | "bash" | "zsh" | "yaml" | "yml" | "toml" | "pl" | "pm" | "r"
        | "cr" | "graphql" | "gql" | "md" | "markdown" | "mdx" | "rst" | "txt" => Family::Hash,
        "rb" | "rake" => Family::Ruby,
        "erl" | "hrl" => Family::Erlang,
        "hs" | "elm" | "purs" => Family::Haskell,
        "lua" => Family::Lua,
        "sql" => Family::Sql,
        "clj" | "cljs" | "cljc" | "edn" | "lisp" | "el" | "scm" | "rkt" => Family::Lisp,
        "ml" | "mli" => Family::Ocaml,
        "fs" | "fsi" | "fsx" => Family::Fsharp,
        "html" | "htm" | "xml" | "svg" => Family::Markup,
        _ => Family::Fallback,
    }
}

/// Scanner state. `Str(left)` counts the characters up to and including the
/// closing quote; `skip` counts delimiter characters still to consume.
/// `Block { depth: 0, .. }` is the tail of a closing delimiter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Code,
    Str(usize),
    Line,
    Block { depth: usize, skip: usize },
    Triple { quote: char, skip: usize },
}

fn starts_with(text: &[char], prefix: &str) -> bool {
    let mut rest = text.iter();
    prefix.chars().all(|c| rest.next() == Some(&c))
}

/// Characters up to and including the `quote` that closes a string on this
/// line, honouring backslash escapes.
fn string_close(quote: char, text: &[char]) -> Option<usize> {
    let mut i = 0;
    while i < text.len() {
        // A backslash that ends the line escapes nothing.
        if text[i] == '\\' && i + 1 < text.len() {
            i += 2;
            continue;
        }
        if text[i] == quote {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// Closing distance of a character literal: one character, or an escape of at
/// most ten characters after the backslash and its first character.
fn char_close(text: &[char]) -> Option<usize> {
    if text.len() >= 2 && text[0] == '\\' {
        return text[2..]
            .iter()
            .take(10)
            .position(|c| *c == '\'')
            .map(|at| at + 3);
    }
    (text.len() >= 2 && text[0] != '\'' && text[1] == '\'').then_some(2)
}

fn has_marker(rules: &Rules, text: &[char]) -> bool {
    rules
        .line_markers
        .iter()
        .any(|marker| starts_with(text, marker))
}

fn opens_block(rules: &Rules, text: &[char]) -> Option<usize> {
    rules
        .block
        .filter(|rule| starts_with(text, rule.opener))
        .map(|rule| rule.opener.len())
}

fn opens_triple(rules: &Rules, text: &[char]) -> bool {
    rules.triple
        && (starts_with(text, "\"\"\"")
            || (rules.single == QuoteMode::String && starts_with(text, "'''")))
}

/// Distance to the closing quote when `c` opens a string on this line.
fn opens_string(rules: &Rules, c: char, rest: &[char]) -> Option<usize> {
    match (c, rules.single) {
        ('"', _) => string_close('"', rest),
        ('\'', QuoteMode::String) => string_close('\'', rest),
        ('\'', QuoteMode::Character) => char_close(rest),
        _ => None,
    }
}

fn tail(skip: usize) -> State {
    if skip == 0 {
        State::Code
    } else {
        State::Block { depth: 0, skip }
    }
}

fn str_next(left: usize) -> State {
    if left == 0 {
        State::Code
    } else {
        State::Str(left)
    }
}

/// One character: the next state, and whether the character is kept (`true`)
/// or blanked. `text` starts at the character.
fn step(rules: &Rules, state: State, text: &[char]) -> (State, bool) {
    let (c, rest) = (text[0], &text[1..]);
    match state {
        State::Code => {
            if let Some(len) = opens_block(rules, text) {
                let skip = len - 1;
                (State::Block { depth: 1, skip }, false)
            } else if has_marker(rules, text) {
                (State::Line, false)
            } else if opens_triple(rules, text) {
                (State::Triple { quote: c, skip: 2 }, false)
            } else {
                (
                    opens_string(rules, c, rest).map_or(State::Code, str_next),
                    true,
                )
            }
        }
        State::Str(left) => {
            if has_marker(rules, text) {
                (State::Line, false)
            } else {
                (str_next(left.saturating_sub(1)), true)
            }
        }
        State::Line => (State::Line, false),
        State::Block { depth: 0, skip } => (tail(skip.saturating_sub(1)), false),
        State::Block { depth, skip } if skip > 0 => (
            State::Block {
                depth,
                skip: skip - 1,
            },
            false,
        ),
        State::Block { depth, .. } => {
            let Some(rule) = rules.block else {
                return (State::Code, false);
            };
            let next = if starts_with(text, rule.closer) {
                let skip = rule.closer.len() - 1;
                if depth == 1 {
                    tail(skip)
                } else {
                    State::Block {
                        depth: depth - 1,
                        skip,
                    }
                }
            } else if rule.nested && starts_with(text, rule.opener) {
                State::Block {
                    depth: depth + 1,
                    skip: rule.opener.len() - 1,
                }
            } else {
                State::Block { depth, skip: 0 }
            };
            (next, false)
        }
        State::Triple { quote, skip } if skip > 0 => (
            State::Triple {
                quote,
                skip: skip - 1,
            },
            false,
        ),
        State::Triple { quote, .. } => {
            let next = if c == '\\' {
                State::Triple { quote, skip: 1 }
            } else if text.len() >= 3 && text[..3].iter().all(|c| *c == quote) {
                tail(2)
            } else {
                State::Triple { quote, skip: 0 }
            };
            (next, false)
        }
    }
}

/// The state entering the next line. Strings and line comments end with their
/// line; only block comments and triple-quoted text continue.
fn carry(state: State) -> State {
    match state {
        State::Code | State::Str(_) | State::Line | State::Block { depth: 0, .. } => State::Code,
        State::Block { depth, .. } => State::Block { depth, skip: 0 },
        State::Triple { quote, .. } => State::Triple { quote, skip: 0 },
    }
}

/// Blank the comments and triple-quoted text of `lines`, the lines of a whole
/// file in order. Returns one line per input line, with every kept character
/// in its original column.
#[must_use]
pub fn scan_text(family: Family, lines: &[&str]) -> Vec<String> {
    let rules = rules_of(family);
    let mut state = State::Code;
    lines
        .iter()
        .map(|line| {
            let chars: Vec<char> = line.chars().collect();
            let mut out = String::with_capacity(line.len());
            for at in 0..chars.len() {
                let (next, keep) = step(&rules, state, &chars[at..]);
                state = next;
                out.push(if keep { chars[at] } else { ' ' });
            }
            state = carry(state);
            out
        })
        .collect()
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
/// nothing.
#[must_use]
pub fn string_span_at(family: Family, text: &str, at: usize) -> Option<Span> {
    let quote = *text.as_bytes().get(at)?;
    let mode = rules_of(family).single;
    if quote != b'"' && (quote != b'\'' || mode == QuoteMode::None) {
        return None;
    }
    let content_start = at + 1;
    let line = text[content_start..].split('\n').next().unwrap_or_default();
    let content_end = if quote == b'\'' && mode == QuoteMode::Character {
        // The longest literal is 13 characters; do not collect the whole line.
        let head: Vec<char> = line.chars().take(13).collect();
        let close = char_close(&head)?;
        content_start
            + head[..close - 1]
                .iter()
                .map(|c| c.len_utf8())
                .sum::<usize>()
    } else {
        content_start + quoted_len(line, quote).unwrap_or(line.len())
    };
    Some(Span {
        content_start,
        content_end,
        quote,
    })
}

/// Byte offset of the closing `quote` in `line` ([`string_close`] on bytes).
fn quoted_len(line: &str, quote: u8) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Every string literal in already scanned `text`.
#[must_use]
pub fn string_spans(family: Family, text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if let Some(span) = string_span_at(family, text, at) {
            spans.push(span);
            at = span.content_end + 1;
        } else {
            at += 1;
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_cover_strings_and_stop_at_the_line_end() {
        let text = "a(\"x\") 'y' \"open é\nlabel";
        let contents: Vec<&str> = string_spans(Family::CLike, text)
            .iter()
            .map(|span| &text[span.content_start..span.content_end])
            .collect();
        assert_eq!(contents, ["x", "y", "open é"]);
    }

    #[test]
    fn primes_and_quoted_symbols_are_not_strings() {
        assert!(string_spans(Family::Haskell, "foldl' label xs'").is_empty());
        assert!(string_spans(Family::Lisp, "'label 'other").is_empty());
        assert_eq!(string_spans(Family::Erlang, "'label'").len(), 1);
        assert_eq!(string_spans(Family::CLike, "'\\u{1F600}' é").len(), 1);
    }
}
