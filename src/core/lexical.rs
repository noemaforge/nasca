//! Comment and string rules for files without a dedicated lexer.
//!
//! Mirrors `formal/NascaProofs/Lexical.lean` rule for rule. Rust,
//! JavaScript/TypeScript, Go and Python have their own lexers in
//! `io::citation_reader`; every other file is scanned with the rules of its
//! language [`Family`], chosen from the file extension ([`family_of`]).
//!
//! [`scan_text`] blanks comments, triple-quoted text and strings that span
//! lines. Three properties matter to the citation gate, and all are proved in
//! the model:
//!
//! - a string continues on the next line only where the language allows it
//!   ([`Rules::spans`], [`Rules::verbatim`]); in every other family a stray
//!   quote can never change how a later line is read;
//! - text in a string that spans lines is blank, comment markers included;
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

/// Comments and text that take whole lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sections {
    /// The family has none.
    None,
    /// `=begin` to `=end`, and everything after `__END__`.
    Ruby,
    /// POD to `=cut`, and everything after `__END__` or `__DATA__`.
    Perl,
}

/// How a family writes heredocs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Heredocs {
    /// The family has none.
    None,
    /// `<<<TAG`.
    Php,
    /// `<<~TAG`, `<<-TAG`, and `<<TAG` when the tag starts with a capital.
    Shell,
}

/// Comment and quote rules of one family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rules {
    /// Line-comment markers.
    pub line_markers: &'static [&'static str],
    /// Block comments.
    pub blocks: &'static [BlockRule],
    /// What a single quote means.
    pub single: QuoteMode,
    /// Whether `"""` (and `'''` where `'` quotes strings) spans lines.
    pub triple: bool,
    /// Quotes whose strings may span lines, and whether `\` escapes in them.
    pub spans: &'static [(char, bool)],
    /// Texts that look like a comment opener and are code.
    pub exceptions: &'static [&'static str],
    /// Markers of string text that runs to the end of the line.
    pub line_strings: &'static [&'static str],
    /// Lua `--[==[ ]==]` comments and `[==[ ]==]` strings.
    pub long_brackets: bool,
    /// `@"..."` strings, which span lines and have no backslash escapes.
    pub verbatim: bool,
    /// Whether a string whose closing quote follows a backslash still closes
    /// when no other quote does: SQL `'\'`.
    pub raw_close: bool,
    /// Prefix of a character literal without quotes: `$"`, `?"`, `\"`.
    pub char_prefix: Option<char>,
    /// Elixir `~r/.../`.
    pub sigils: bool,
    /// Comments that take whole lines.
    pub sections: Sections,
    /// Heredoc syntax.
    pub heredocs: Heredocs,
    /// Text outside the program: PHP's `?> ... <?`. A file that contains the
    /// closer starts in it.
    pub template: Option<BlockRule>,
}

/// Language families that share comment and quote rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    /// Java, C, C++: `//`, `/* */`, `'x'`.
    CLike,
    /// C#: as [`Self::CLike`] with `@"..."` strings.
    Csharp,
    /// D: `//`, `/* */`, nested `/+ +/`.
    Dlang,
    /// V: `//`, nested `/* */`, `'...'` strings.
    Vlang,
    /// Kotlin, Scala, Swift: as [`Self::CLike`] with nested block comments.
    CNested,
    /// Groovy, protobuf, CSS, JSON: as [`Self::CLike`] with `'...'` strings.
    CQuoted,
    /// Dart: as [`Self::CQuoted`] with nested block comments.
    Dart,
    /// Zig: `//`, and `\\` strings.
    Zig,
    /// Gleam: `//`.
    Gleam,
    /// Blood: `//`, and `"""` strings.
    Blood,
    /// PHP: `//`, `#` (but not `#[`), `/* */`, heredocs, `?> <?`.
    Php,
    /// Shell, YAML, TOML, Crystal, GraphQL, plain text: `#`.
    Hash,
    /// Elixir: `#`.
    Elixir,
    /// R: `#`.
    R,
    /// Perl: `#`, POD, heredocs.
    Perl,
    /// Markdown and MDX: `#`, `<!-- -->`, `{/* */}`.
    Markdown,
    /// Ruby: `#`, `=begin`/`=end`, heredocs.
    Ruby,
    /// Erlang: `%`.
    Erlang,
    /// Haskell, Elm, PureScript: `--`, `{- -}`.
    Haskell,
    /// Lua: `--`, `--[[ ]]` and `[[ ]]` at any level.
    Lua,
    /// SQL: `--`, `# `, nested `/* */`.
    Sql,
    /// Clojure and other Lisps: `;`, `#_`, `#| |#`.
    Lisp,
    /// OCaml: `(* *)`, and `{| |}` strings.
    Ocaml,
    /// F#: `//`, `(* *)`.
    Fsharp,
    /// HTML and XML: `<!-- -->`.
    Markup,
    /// Any other file: `//`, `#`, `/* */`.
    Fallback,
}

const fn block(opener: &'static str, closer: &'static str, nested: bool) -> BlockRule {
    BlockRule {
        opener,
        closer,
        nested,
    }
}

const SLASH: BlockRule = block("/*", "*/", false);
const SLASH_NESTED: BlockRule = block("/*", "*/", true);
const ML: BlockRule = block("(*", "*)", true);
const HTML: BlockRule = block("<!--", "-->", false);
const D_NESTED: BlockRule = block("/+", "+/", true);
const MDX: BlockRule = block("{/*", "*/}", false);
const HASKELL: BlockRule = block("{-", "-}", true);
const LISP: BlockRule = block("#|", "|#", true);
const OCAML_QUOTED: BlockRule = block("{|", "|}", false);
const PHP_TEMPLATE: BlockRule = block("?>", "<?", false);

const fn plain(
    line_markers: &'static [&'static str],
    blocks: &'static [BlockRule],
    single: QuoteMode,
) -> Rules {
    Rules {
        line_markers,
        blocks,
        single,
        triple: false,
        spans: &[],
        exceptions: &[],
        line_strings: &[],
        long_brackets: false,
        verbatim: false,
        raw_close: false,
        char_prefix: None,
        sigils: false,
        sections: Sections::None,
        heredocs: Heredocs::None,
        template: None,
    }
}

/// The comment and quote rules of `family`.
#[must_use]
pub const fn rules_of(family: Family) -> Rules {
    use QuoteMode::{Character, None as Plain, String as Quoted};
    match family {
        Family::CLike => Rules {
            triple: true,
            ..plain(&["//"], &[SLASH], Character)
        },
        Family::Csharp => Rules {
            triple: true,
            verbatim: true,
            ..plain(&["//"], &[SLASH], Character)
        },
        Family::Dlang => Rules {
            spans: &[('"', true), ('`', false)],
            ..plain(&["//"], &[SLASH, D_NESTED], Character)
        },
        Family::Vlang => Rules {
            spans: &[('"', true)],
            ..plain(&["//"], &[SLASH_NESTED], Quoted)
        },
        Family::CNested => Rules {
            triple: true,
            ..plain(&["//"], &[SLASH_NESTED], Character)
        },
        Family::CQuoted => Rules {
            triple: true,
            ..plain(&["//"], &[SLASH], Quoted)
        },
        Family::Dart => Rules {
            triple: true,
            ..plain(&["//"], &[SLASH_NESTED], Quoted)
        },
        Family::Zig => Rules {
            line_strings: &["\\\\"],
            ..plain(&["//"], &[], Character)
        },
        Family::Gleam => Rules {
            spans: &[('"', true)],
            ..plain(&["//"], &[], Character)
        },
        Family::Blood => Rules {
            triple: true,
            ..plain(&["//"], &[], Character)
        },
        Family::Php => Rules {
            spans: &[('"', true), ('\'', true)],
            exceptions: &["#["],
            heredocs: Heredocs::Php,
            template: Some(PHP_TEMPLATE),
            ..plain(&["//", "#"], &[SLASH, PHP_TEMPLATE], Quoted)
        },
        Family::Hash => Rules {
            triple: true,
            ..plain(&["#"], &[], Quoted)
        },
        Family::Elixir => Rules {
            triple: true,
            spans: &[('"', true)],
            char_prefix: Some('?'),
            sigils: true,
            ..plain(&["#"], &[], Quoted)
        },
        Family::R => Rules {
            spans: &[('"', true), ('\'', true)],
            ..plain(&["#"], &[], Quoted)
        },
        Family::Perl => Rules {
            sections: Sections::Perl,
            heredocs: Heredocs::Shell,
            ..plain(&["#"], &[], Quoted)
        },
        Family::Markdown => Rules {
            triple: true,
            ..plain(&["#"], &[HTML, MDX], Quoted)
        },
        Family::Ruby => Rules {
            sections: Sections::Ruby,
            heredocs: Heredocs::Shell,
            ..plain(&["#"], &[], Quoted)
        },
        Family::Erlang => Rules {
            triple: true,
            spans: &[('"', true)],
            char_prefix: Some('$'),
            ..plain(&["%"], &[], Quoted)
        },
        Family::Haskell => Rules {
            triple: true,
            ..plain(&["--"], &[HASKELL], Character)
        },
        Family::Lua => Rules {
            long_brackets: true,
            ..plain(&["--"], &[], Quoted)
        },
        Family::Sql => Rules {
            spans: &[('\'', true)],
            raw_close: true,
            ..plain(&["--", "# "], &[SLASH_NESTED], Quoted)
        },
        Family::Lisp => Rules {
            spans: &[('"', true)],
            char_prefix: Some('\\'),
            ..plain(&[";", "#_"], &[LISP], Plain)
        },
        Family::Ocaml => Rules {
            spans: &[('"', true)],
            ..plain(&[], &[ML, OCAML_QUOTED], Character)
        },
        Family::Fsharp => Rules {
            triple: true,
            spans: &[('"', true)],
            exceptions: &["(*)"],
            verbatim: true,
            ..plain(&["//"], &[ML], Character)
        },
        Family::Markup => plain(&[], &[HTML], Plain),
        Family::Fallback => Rules {
            triple: true,
            ..plain(&["//", "#"], &[SLASH], Quoted)
        },
    }
}

/// The family of a lower-case file extension. Files without an extension and
/// unlisted extensions use [`Family::Fallback`].
#[must_use]
pub fn family_of(extension: Option<&str>) -> Family {
    match extension.unwrap_or_default() {
        "java" | "c" | "h" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => Family::CLike,
        "cs" => Family::Csharp,
        "d" => Family::Dlang,
        "v" => Family::Vlang,
        "kt" | "kts" | "scala" | "sc" | "swift" => Family::CNested,
        "groovy" | "gradle" | "proto" | "css" | "scss" | "less" | "json" | "jsonc" | "json5" => {
            Family::CQuoted
        }
        "dart" => Family::Dart,
        "zig" => Family::Zig,
        "gleam" => Family::Gleam,
        "blood" => Family::Blood,
        "php" => Family::Php,
        "sh" | "bash" | "zsh" | "yaml" | "yml" | "toml" | "cr" | "graphql" | "gql" | "rst"
        | "txt" => Family::Hash,
        "ex" | "exs" => Family::Elixir,
        "r" => Family::R,
        "pl" | "pm" => Family::Perl,
        "md" | "markdown" | "mdx" => Family::Markdown,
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

/// An open block comment. The model stores a long bracket as a
/// [`BlockRule`] with its closer spelled out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    Rule(BlockRule),
    /// A Lua long bracket with this many `=`.
    Long(usize),
}

impl Block {
    /// Length of the closing delimiter when `text` starts with it.
    fn closes(self, text: &[char]) -> Option<usize> {
        match self {
            Self::Rule(rule) => starts_with(text, rule.closer).then_some(rule.closer.len()),
            Self::Long(level) => (text.len() >= level + 2
                && text[0] == ']'
                && text[level + 1] == ']'
                && text[1..=level].iter().all(|c| *c == '='))
            .then_some(level + 2),
        }
    }

    /// Length of the opening delimiter when `text` starts a nested comment.
    fn nests(self, text: &[char]) -> Option<usize> {
        match self {
            Self::Rule(rule) if rule.nested && starts_with(text, rule.opener) => {
                Some(rule.opener.len())
            }
            _ => None,
        }
    }
}

/// Scanner state. `skip` counts delimiter characters still to consume.
#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Code,
    /// In a string that closes on this line, this many characters from here.
    Str(usize),
    Line,
    /// In a block comment, inside `depth` enclosing ones.
    Block {
        open: Block,
        depth: usize,
        skip: usize,
    },
    /// The tail of a closing delimiter.
    Closing(usize),
    Triple {
        quote: char,
        skip: usize,
    },
    /// In a string that spans lines.
    Text {
        quote: char,
        escapes: bool,
        skip: usize,
    },
    Section,
    Ended,
    /// In the bodies of the heredocs with these tags.
    Heredoc(Vec<String>),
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

/// The same for a verbatim string, where a doubled quote is a quote.
fn verbatim_close(text: &[char]) -> Option<usize> {
    let mut i = 0;
    while i < text.len() {
        if text[i] == '"' {
            if text.get(i + 1) != Some(&'"') {
                return Some(i + 1);
            }
            i += 1;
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

/// Length of the exception at the start of `text`.
fn exception_len(rules: &Rules, text: &[char]) -> Option<usize> {
    rules
        .exceptions
        .iter()
        .find(|exception| starts_with(text, exception))
        .map(|exception| exception.len())
}

fn has_marker(rules: &Rules, text: &[char]) -> bool {
    exception_len(rules, text).is_none()
        && rules
            .line_markers
            .iter()
            .any(|marker| starts_with(text, marker))
}

/// Number of `=` before the second `[` of a Lua long bracket.
fn bracket_level(text: &[char]) -> Option<usize> {
    let level = text.iter().take_while(|c| **c == '=').count();
    (text.get(level) == Some(&'[')).then_some(level)
}

/// The block comment that opens here, and the length of its opener.
fn opens_block(rules: &Rules, text: &[char]) -> Option<(Block, usize)> {
    if rules.long_brackets {
        let opener = if starts_with(text, "--[") {
            3
        } else if starts_with(text, "[") {
            1
        } else {
            return None;
        };
        let level = bracket_level(&text[opener..])?;
        return Some((Block::Long(level), opener + level + 1));
    }
    if exception_len(rules, text).is_some() {
        return None;
    }
    rules
        .blocks
        .iter()
        .find(|rule| starts_with(text, rule.opener))
        .map(|rule| (Block::Rule(*rule), rule.opener.len()))
}

fn opens_triple(rules: &Rules, text: &[char]) -> bool {
    rules.triple
        && (starts_with(text, "\"\"\"")
            || (rules.single == QuoteMode::String && starts_with(text, "'''")))
}

/// Length of the prefix of a verbatim string, its quote included.
fn verbatim_prefix(rules: &Rules, text: &[char]) -> Option<usize> {
    if !rules.verbatim {
        None
    } else if starts_with(text, "@\"") {
        Some(2)
    } else if starts_with(text, "@$\"") {
        Some(3)
    } else {
        None
    }
}

/// Characters after the prefix `c` that belong to a character literal. Only
/// those that could be misread matter.
fn char_literal(rules: &Rules, c: char, rest: &[char]) -> Option<usize> {
    if rules.char_prefix != Some(c) {
        return None;
    }
    match rest {
        ['\\', _, ..] => Some(if c == '\\' { 1 } else { 2 }),
        ['"' | '\'', ..] => Some(1),
        _ => None,
    }
}

/// Characters of a sigil after its `~`: letters, then a delimited body.
fn opens_sigil(rules: &Rules, c: char, rest: &[char]) -> Option<usize> {
    if !rules.sigils || c != '~' {
        return None;
    }
    let name = rest.iter().take_while(|c| c.is_ascii_alphabetic()).count();
    if name == 0 {
        return None;
    }
    let closer = match rest.get(name)? {
        '/' => '/',
        '|' => '|',
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        _ => return None,
    };
    string_close(closer, &rest[name + 1..]).map(|len| name + 1 + len)
}

/// Distance to the closing quote when `c` opens a string on this line.
fn opens_string(rules: &Rules, c: char, rest: &[char]) -> Option<usize> {
    match (c, rules.single) {
        ('"', _) => string_close('"', rest),
        ('\'', QuoteMode::String) => string_close('\'', rest).or_else(|| {
            let raw = rest.iter().position(|c| *c == '\'')?;
            rules.raw_close.then_some(raw + 1)
        }),
        ('\'', QuoteMode::Character) => char_close(rest),
        _ => None,
    }
}

/// Tail of a delimiter of which `skip` characters remain.
fn tail(skip: usize) -> State {
    if skip == 0 {
        State::Code
    } else {
        State::Closing(skip)
    }
}

fn str_next(left: usize) -> State {
    if left == 0 {
        State::Code
    } else {
        State::Str(left)
    }
}

/// A character of code: the next state, and whether the character is kept.
fn step_code(rules: &Rules, text: &[char]) -> (State, bool) {
    let (c, rest) = (text[0], &text[1..]);
    if let Some((open, len)) = opens_block(rules, text) {
        let (depth, skip) = (0, len - 1);
        return (State::Block { open, depth, skip }, false);
    }
    let line_string = |marker: &&str| starts_with(text, marker);
    if has_marker(rules, text) || rules.line_strings.iter().any(line_string) {
        return (State::Line, false);
    }
    if let Some(len) = verbatim_prefix(rules, text) {
        return match verbatim_close(&text[len..]) {
            Some(left) => (str_next(len - 1 + left), true),
            None => (
                State::Text {
                    quote: '"',
                    escapes: false,
                    skip: len - 1,
                },
                false,
            ),
        };
    }
    if opens_triple(rules, text) {
        return (State::Triple { quote: c, skip: 2 }, false);
    }
    let literal = char_literal(rules, c, rest)
        .or_else(|| opens_sigil(rules, c, rest))
        .or_else(|| opens_string(rules, c, rest));
    if let Some(left) = literal {
        return (str_next(left), true);
    }
    match rules.spans.iter().find(|(quote, _)| *quote == c) {
        Some(&(quote, escapes)) => (
            State::Text {
                quote,
                escapes,
                skip: 0,
            },
            false,
        ),
        None => (State::Code, true),
    }
}

/// A character of a block comment.
fn step_block(rules: &Rules, open: Block, depth: usize, text: &[char]) -> State {
    let (depth, len) = if let Some(len) = exception_len(rules, text) {
        (depth, len)
    } else if let Some(len) = open.closes(text) {
        if depth == 0 {
            return tail(len - 1);
        }
        (depth - 1, len)
    } else if let Some(len) = open.nests(text) {
        (depth + 1, len)
    } else {
        (depth, 1)
    };
    let skip = len - 1;
    State::Block { open, depth, skip }
}

/// One character: the next state, and whether the character is kept (`true`)
/// or blanked. `text` starts at the character.
fn step(rules: &Rules, state: State, text: &[char]) -> (State, bool) {
    let c = text[0];
    let next = match state {
        State::Code => return step_code(rules, text),
        State::Str(left) => return (str_next(left.saturating_sub(1)), true),
        State::Closing(skip) => tail(skip.saturating_sub(1)),
        State::Block { open, depth, skip } => match skip.checked_sub(1) {
            Some(skip) => State::Block { open, depth, skip },
            None => step_block(rules, open, depth, text),
        },
        State::Triple { quote, skip } => match skip.checked_sub(1) {
            Some(skip) => State::Triple { quote, skip },
            None if c == '\\' => State::Triple { quote, skip: 1 },
            None if text.len() >= 3 && text[..3].iter().all(|c| *c == quote) => tail(2),
            None => State::Triple { quote, skip: 0 },
        },
        State::Text {
            quote,
            escapes,
            skip,
        } => {
            let skip = match skip.checked_sub(1) {
                Some(skip) => skip,
                None if escapes && c == '\\' => 1,
                // A doubled quote is text: that is how SQL and verbatim
                // strings write one, and elsewhere it is not valid code.
                None if c == quote && text.get(1) == Some(&quote) => 1,
                None if c == quote => return (State::Code, false),
                None => 0,
            };
            State::Text {
                quote,
                escapes,
                skip,
            }
        }
        State::Line | State::Section | State::Ended | State::Heredoc(_) => state,
    };
    (next, false)
}

fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r')
}

fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `word` starts the line and is not followed by a character that satisfies
/// `more`.
fn starts_line(word: &str, more: fn(char) -> bool, line: &str) -> bool {
    line.strip_prefix(word)
        .is_some_and(|rest| !rest.starts_with(more))
}

fn not_blank(c: char) -> bool {
    !is_blank(c)
}

fn is_letter(c: char) -> bool {
    c.is_ascii_alphabetic()
}

fn opens_section(sections: Sections, line: &str) -> bool {
    match sections {
        Sections::None => false,
        Sections::Ruby => starts_line("=begin", not_blank, line),
        Sections::Perl => line
            .strip_prefix('=')
            .is_some_and(|rest| rest.starts_with(is_letter)),
    }
}

fn closes_section(sections: Sections, line: &str) -> bool {
    match sections {
        Sections::None => true,
        Sections::Ruby => starts_line("=end", not_blank, line),
        Sections::Perl => starts_line("=cut", is_letter, line),
    }
}

/// The rest of the file is data.
fn ends_code(sections: Sections, line: &str) -> bool {
    match sections {
        Sections::None => false,
        Sections::Ruby => starts_line("__END__", not_blank, line),
        Sections::Perl => {
            starts_line("__END__", is_name, line) || starts_line("__DATA__", is_name, line)
        }
    }
}

/// The name at the start of a heredoc tag, after an optional quote.
fn tag_name(text: &[char]) -> Option<String> {
    let text = match text {
        ['"' | '\'', rest @ ..] => rest,
        _ => text,
    };
    let name: String = text.iter().copied().take_while(|c| is_name(*c)).collect();
    name.starts_with(|c: char| !c.is_ascii_digit())
        .then_some(name)
}

/// The tag of a heredoc that starts at `text`.
fn heredoc_tag(heredocs: Heredocs, text: &[char]) -> Option<String> {
    match (heredocs, text) {
        (Heredocs::Php, ['<', '<', '<', rest @ ..]) => {
            let blanks = rest.iter().take_while(|c| is_blank(**c)).count();
            tag_name(&rest[blanks..])
        }
        (Heredocs::Shell, ['<', '<', '~' | '-', rest @ ..]) => tag_name(rest),
        (Heredocs::Shell, ['<', '<', rest @ ..]) => {
            tag_name(rest).filter(|name| name.starts_with(|c: char| c.is_ascii_uppercase()))
        }
        _ => None,
    }
}

fn closes_heredoc(heredocs: Heredocs, tag: &str, line: &str) -> bool {
    let line = line.trim_start_matches(is_blank);
    match heredocs {
        Heredocs::Php => starts_line(tag, is_name, line),
        _ => line
            .strip_prefix(tag)
            .is_some_and(|rest| rest.chars().all(is_blank)),
    }
}

/// The state after a line that is blank as a whole; `None` for a line that is
/// read character by character.
fn whole_line(rules: &Rules, state: &State, line: &str) -> Option<State> {
    match state {
        State::Ended => Some(State::Ended),
        State::Section if closes_section(rules.sections, line) => Some(State::Code),
        State::Section => Some(State::Section),
        State::Heredoc(tags) => Some(match tags.split_first() {
            Some((tag, more)) if !closes_heredoc(rules.heredocs, tag, line) => {
                State::Heredoc([std::slice::from_ref(tag), more].concat())
            }
            Some((_, more)) if !more.is_empty() => State::Heredoc(more.to_vec()),
            _ => State::Code,
        }),
        State::Code if opens_section(rules.sections, line) => Some(State::Section),
        State::Code if ends_code(rules.sections, line) => Some(State::Ended),
        _ => None,
    }
}

/// The state entering the next line, given the tags of the heredocs that
/// start there. Kept strings and line comments end with their line.
fn carry(state: State, tags: Vec<String>) -> State {
    match state {
        State::Block { open, depth, .. } => {
            let skip = 0;
            State::Block { open, depth, skip }
        }
        State::Triple { quote, .. } => State::Triple { quote, skip: 0 },
        State::Text { quote, escapes, .. } => State::Text {
            quote,
            escapes,
            skip: 0,
        },
        State::Section | State::Ended | State::Heredoc(_) => state,
        State::Code | State::Str(_) | State::Line | State::Closing(_) if tags.is_empty() => {
            State::Code
        }
        State::Code | State::Str(_) | State::Line | State::Closing(_) => State::Heredoc(tags),
    }
}

/// The state at the top of a file.
fn start_state(rules: &Rules, lines: &[&str]) -> State {
    match rules.template {
        Some(rule) if lines.iter().any(|line| line.contains(rule.closer)) => State::Block {
            open: Block::Rule(rule),
            depth: 0,
            skip: 0,
        },
        _ => State::Code,
    }
}

/// Blank the comments, triple-quoted text and strings that span lines of
/// `lines`, the lines of a whole file in order. Returns one line per input
/// line, with every kept character in its original column.
#[must_use]
pub fn scan_text(family: Family, lines: &[&str]) -> Vec<String> {
    let rules = rules_of(family);
    let mut state = start_state(&rules, lines);
    lines
        .iter()
        .map(|line| {
            if let Some(next) = whole_line(&rules, &state, line) {
                state = next;
                return " ".repeat(line.chars().count());
            }
            let chars: Vec<char> = line.chars().collect();
            let mut out = String::with_capacity(line.len());
            let mut tags = Vec::new();
            // Blanks the rest of the line without changing how it is read.
            let mut cut = false;
            for at in 0..chars.len() {
                let text = &chars[at..];
                match state {
                    State::Code => tags.extend(heredoc_tag(rules.heredocs, text)),
                    State::Str(_) => cut |= has_marker(&rules, text),
                    _ => {}
                }
                let current = std::mem::replace(&mut state, State::Code);
                let (next, keep) = step(&rules, current, text);
                state = next;
                out.push(if keep && !cut { chars[at] } else { ' ' });
            }
            state = carry(std::mem::replace(&mut state, State::Code), tags);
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
    let bytes = text.as_bytes();
    let quote = *bytes.get(at)?;
    let rules = rules_of(family);
    let mode = rules.single;
    if quote != b'"' && (quote != b'\'' || mode == QuoteMode::None) {
        return None;
    }
    // `?"`, `$"` and `\\"` are character literals.
    let before = |back: usize| Some(char::from(*bytes.get(at.checked_sub(back)?)?));
    if rules.char_prefix.is_some()
        && before(1) == rules.char_prefix
        && before(2) != rules.char_prefix
    {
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
    } else if quote == b'"'
        && rules.verbatim
        && (before(1) == Some('@') || (before(1) == Some('$') && before(2) == Some('@')))
    {
        let chars: Vec<char> = line.chars().collect();
        verbatim_close(&chars).map_or(content_start + line.len(), |close| {
            content_start
                + chars[..close - 1]
                    .iter()
                    .map(|c| c.len_utf8())
                    .sum::<usize>()
        })
    } else {
        let raw = || line.find('\'').filter(|_| rules.raw_close);
        content_start
            + quoted_len(line, quote)
                .or_else(|| if quote == b'\'' { raw() } else { None })
                .unwrap_or(line.len())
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
