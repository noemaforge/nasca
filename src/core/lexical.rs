//! Comment and string rules for files without a dedicated lexer.
//!
//! Mirrors `formal/NascaProofs/Lexical.lean` rule for rule. Rust,
//! JavaScript/TypeScript, Go and Python have their own lexers in
//! `io::citation_reader`; every other file is scanned with the rules of its
//! language [`Family`], chosen from the file name ([`family_of`]).
//!
//! [`scan_text`] blanks comments, triple-quoted text and strings that span
//! lines. What the citation gate relies on, all proved in the model:
//!
//! - a comment, a triple-quoted text, a string that spans lines and a heredoc
//!   open only when their terminator occurs later in the file; otherwise the
//!   opener is ordinary code. Except in OCaml and F#, a block comment or a
//!   heredoc therefore always ends before the file does. PHP's `?>` and the
//!   whole-line sections of Ruby and Perl may run to the end;
//! - a quote is carried to the next line only where the language allows it
//!   ([`Rules::spans`], [`Rules::verbatim`], [`Rules::sigils`]);
//! - text in a string that spans lines is blank, comment markers included;
//! - a line-comment marker cuts the line even inside an ordinary string, so
//!   commented text never survives as code (fail closed).
//!
//! These rules do not make a misread token impossible. An opener that is not
//! one in the real language can still pair with a terminator below it, and
//! then hides the lines between them.
//!
//! [`string_spans`] finds the string literals left in already scanned text;
//! it uses the same quote rules and is not part of the model.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;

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
    /// Whether it may run to the end of the file: PHP's `?>`.
    pub to_end: bool,
}

/// Whether `"""` (and `'''` where `'` quotes strings) spans lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Triple {
    /// It does not.
    None,
    /// It does, and `\` escapes in it.
    Escaped,
    /// It does, and `\` is an ordinary character.
    Raw,
}

/// Text whose closing delimiter depends on the opening one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RawStyle {
    /// The family has none.
    None,
    /// `[==[ ]==]`, a comment after this marker: Lua, CMake.
    Long(&'static str),
    /// `{id|...|id}`: OCaml.
    Pipe,
    /// `R"id(...)id"`, `r"..."` in R: C++, R.
    Paren,
    /// `#"..."#`, `#"""..."""#`: Swift. In Blood a `#"` is an error, and its text
    /// is no evidence; [`Rules::literals`] reads `r#"..."#`.
    Hash,
    /// Three or more quotes, closed by as many: C#.
    Quotes,
}

/// An expression inside a string, as in `"${x ?: "y"}"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Hole {
    /// Its last character is the bracket that must balance.
    pub opener: &'static str,
    /// Whether single-quoted strings have it too.
    pub single: bool,
    /// Whether only strings written `$"..."` have it, where `{{` is text.
    pub dollar: bool,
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
    /// `<<TAG`, `<<~TAG`, `<<-TAG`.
    Ruby,
    /// `<<TAG`, `<<~TAG`, `<< "TAG"`.
    Perl,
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
    /// Triple-quoted text.
    pub triple: Triple,
    /// Quotes whose strings may span lines, and whether `\` escapes in them.
    pub spans: &'static [(char, bool)],
    /// Texts that look like a comment opener and are code.
    pub exceptions: &'static [&'static str],
    /// Markers of string text that runs to the end of the line.
    pub line_strings: &'static [&'static str],
    /// Raw text with a variable delimiter.
    pub raw: RawStyle,
    /// Expressions inside strings.
    pub hole: Option<Hole>,
    /// `@"..."` strings, which span lines and have no backslash escapes.
    pub verbatim: bool,
    /// Blood's string literals, which may span lines and stand inside each
    /// other. [`Literals`] reads them.
    pub literals: bool,
    /// Whether `\` may be an ordinary character before a closing `'`: SQL.
    pub raw_close: bool,
    /// V's character literals in backquotes.
    pub rune: bool,
    /// Prefix of a character literal without quotes: `$"`, `?"`, `\"`.
    pub char_prefix: Option<char>,
    /// Elixir `~r/.../`, which may span lines.
    pub sigils: bool,
    /// Whether strings and `exceptions` are skipped inside a block comment:
    /// OCaml, F#.
    pub tokens_in_blocks: bool,
    /// Whether a block comment opens only at the start of a line or after a
    /// blank, so that `dist/*` opens none.
    pub loose_blocks: bool,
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
    /// Java: `//`, `/* */`, `'x'`, `"""`.
    CLike,
    /// C and C++: as [`Self::CLike`] with `R"(...)"` instead of `"""`.
    Cpp,
    /// C#: as [`Self::CLike`] with `@"..."` and `$"..."` strings.
    Csharp,
    /// D: `//`, `/* */`, nested `/+ +/`.
    Dlang,
    /// V: `//`, nested `/* */`, `'...'` strings, `` `x` `` characters.
    Vlang,
    /// Kotlin, Scala: as [`Self::CLike`] with nested block comments.
    CNested,
    /// Swift: `//`, nested `/* */`, `#"..."#`.
    Swift,
    /// Protobuf, CSS, JSON: as [`Self::CLike`] with `'...'` strings.
    CQuoted,
    /// Groovy: as [`Self::CQuoted`] with `"""`.
    Groovy,
    /// Dart: as [`Self::Groovy`] with nested block comments.
    Dart,
    /// Zig: `//`, and `\\` strings.
    Zig,
    /// Gleam: `//`.
    Gleam,
    /// Blood: `//`, and string literals that span lines.
    Blood,
    /// PHP: `//`, `#` (but not `#[`), `/* */`, heredocs, `?> <?`.
    Php,
    /// Shell, make, Dockerfiles, YAML, plain text and other configuration
    /// files: `#`.
    Hash,
    /// TOML, GraphQL, Starlark: `#`, and `"""` strings.
    Toml,
    /// PowerShell: `#`, `<# #>`.
    Powershell,
    /// CMake: `#`, `#[[ ]]` and `[[ ]]` at any level.
    Cmake,
    /// Elixir: `#`.
    Elixir,
    /// R: `#`.
    R,
    /// Perl: `#`, POD, heredocs.
    Perl,
    /// Markdown and MDX: `#`, `<!-- -->`, `{/* */}`.
    Markdown,
    /// Ruby and Crystal: `#`, `=begin`/`=end`, heredocs.
    Ruby,
    /// Erlang: `%`.
    Erlang,
    /// Haskell, Elm, PureScript: `--`, `{- -}`.
    Haskell,
    /// Lua: `--`, `--[[ ]]` and `[[ ]]` at any level.
    Lua,
    /// SQL: `--`, `# `, nested `/* */`.
    Sql,
    /// Clojure, Common Lisp, Scheme: `;`, `#_`, `#| |#`.
    Lisp,
    /// Emacs Lisp: `;`.
    Elisp,
    /// OCaml: `(* *)`, and `{id| |id}` strings.
    Ocaml,
    /// F#: `//`, `(* *)`.
    Fsharp,
    /// HTML and XML: `<!-- -->`.
    Markup,
    /// Any other file: `//`, `#`, and `/* */` and `<!-- -->` where the opener
    /// follows a blank or starts the line.
    Fallback,
}

const fn block(opener: &'static str, closer: &'static str, nested: bool) -> BlockRule {
    BlockRule {
        opener,
        closer,
        nested,
        to_end: false,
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
const POWERSHELL: BlockRule = block("<#", "#>", false);
const PHP_TEMPLATE: BlockRule = BlockRule {
    to_end: true,
    ..block("?>", "<?", false)
};

const fn hole(opener: &'static str, single: bool) -> Option<Hole> {
    let dollar = false;
    Some(Hole {
        opener,
        single,
        dollar,
    })
}

const fn plain(
    line_markers: &'static [&'static str],
    blocks: &'static [BlockRule],
    single: QuoteMode,
) -> Rules {
    Rules {
        line_markers,
        blocks,
        single,
        triple: Triple::None,
        spans: &[],
        exceptions: &[],
        line_strings: &[],
        raw: RawStyle::None,
        hole: None,
        verbatim: false,
        literals: false,
        raw_close: false,
        rune: false,
        char_prefix: None,
        sigils: false,
        tokens_in_blocks: false,
        loose_blocks: false,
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
            triple: Triple::Escaped,
            ..plain(&["//"], &[SLASH], Character)
        },
        Family::Cpp => Rules {
            raw: RawStyle::Paren,
            ..plain(&["//"], &[SLASH], Character)
        },
        Family::Csharp => Rules {
            raw: RawStyle::Quotes,
            hole: Some(Hole {
                opener: "{",
                single: false,
                dollar: true,
            }),
            verbatim: true,
            ..plain(&["//"], &[SLASH], Character)
        },
        Family::Dlang => Rules {
            spans: &[('"', true), ('`', false)],
            ..plain(&["//"], &[SLASH, D_NESTED], Character)
        },
        Family::Vlang => Rules {
            spans: &[('"', true), ('\'', true)],
            hole: hole("${", true),
            rune: true,
            ..plain(&["//"], &[SLASH_NESTED], Quoted)
        },
        Family::CNested => Rules {
            triple: Triple::Raw,
            hole: hole("${", false),
            ..plain(&["//"], &[SLASH_NESTED], Character)
        },
        Family::Swift => Rules {
            triple: Triple::Escaped,
            raw: RawStyle::Hash,
            hole: hole("\\(", false),
            ..plain(&["//"], &[SLASH_NESTED], Plain)
        },
        Family::CQuoted => plain(&["//"], &[SLASH], Quoted),
        Family::Groovy => Rules {
            triple: Triple::Escaped,
            hole: hole("${", false),
            ..plain(&["//"], &[SLASH], Quoted)
        },
        Family::Dart => Rules {
            triple: Triple::Escaped,
            hole: hole("${", true),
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
            raw: RawStyle::Hash,
            literals: true,
            ..plain(&["//"], &[], Character)
        },
        Family::Php => Rules {
            spans: &[('"', true), ('\'', true)],
            exceptions: &["#["],
            hole: hole("{$", false),
            heredocs: Heredocs::Php,
            template: Some(PHP_TEMPLATE),
            ..plain(&["//", "#"], &[SLASH, PHP_TEMPLATE], Quoted)
        },
        Family::Hash => plain(&["#"], &[], Quoted),
        Family::Toml => Rules {
            triple: Triple::Escaped,
            ..plain(&["#"], &[], Quoted)
        },
        Family::Powershell => plain(&["#"], &[POWERSHELL], Quoted),
        Family::Cmake => Rules {
            raw: RawStyle::Long("#"),
            ..plain(&["#"], &[], Plain)
        },
        Family::Elixir => Rules {
            triple: Triple::Escaped,
            spans: &[('"', true), ('\'', true)],
            hole: hole("#{", true),
            char_prefix: Some('?'),
            sigils: true,
            ..plain(&["#"], &[], Quoted)
        },
        Family::R => Rules {
            spans: &[('"', true), ('\'', true)],
            raw: RawStyle::Paren,
            ..plain(&["#"], &[], Quoted)
        },
        Family::Perl => Rules {
            sections: Sections::Perl,
            heredocs: Heredocs::Perl,
            ..plain(&["#"], &[], Quoted)
        },
        Family::Markdown => plain(&["#"], &[HTML, MDX], Quoted),
        Family::Ruby => Rules {
            hole: hole("#{", false),
            sections: Sections::Ruby,
            heredocs: Heredocs::Ruby,
            ..plain(&["#"], &[], Quoted)
        },
        Family::Erlang => Rules {
            triple: Triple::Raw,
            spans: &[('"', true)],
            char_prefix: Some('$'),
            ..plain(&["%"], &[], Quoted)
        },
        Family::Haskell => Rules {
            triple: Triple::Escaped,
            ..plain(&["--"], &[HASKELL], Character)
        },
        Family::Lua => Rules {
            raw: RawStyle::Long("--"),
            ..plain(&["--"], &[], Quoted)
        },
        Family::Sql => Rules {
            spans: &[('\'', true), ('"', true)],
            raw_close: true,
            ..plain(&["--", "# "], &[SLASH_NESTED], Quoted)
        },
        Family::Lisp => Rules {
            spans: &[('"', true)],
            char_prefix: Some('\\'),
            ..plain(&[";", "#_"], &[LISP], Plain)
        },
        Family::Elisp => Rules {
            spans: &[('"', true)],
            char_prefix: Some('?'),
            ..plain(&[";"], &[], Plain)
        },
        Family::Ocaml => Rules {
            spans: &[('"', true)],
            raw: RawStyle::Pipe,
            tokens_in_blocks: true,
            ..plain(&[], &[ML], Character)
        },
        Family::Fsharp => Rules {
            triple: Triple::Raw,
            spans: &[('"', true)],
            exceptions: &["(*)"],
            verbatim: true,
            tokens_in_blocks: true,
            ..plain(&["//"], &[ML], Character)
        },
        Family::Markup => plain(&[], &[HTML], Plain),
        Family::Fallback => Rules {
            triple: Triple::Escaped,
            loose_blocks: true,
            ..plain(&["//", "#"], &[SLASH, HTML], Quoted)
        },
    }
}

/// The family of a file known by name. `stem` is the lower-case name up to
/// its first dot, not counting a leading one ([`name_stem`]).
fn family_of_name(stem: &str) -> Option<Family> {
    Some(match stem {
        "makefile" | "gnumakefile" | "dockerfile" | "containerfile" | "justfile" | "caddyfile"
        | "procfile" | "codeowners" | ".env" | ".envrc" | ".gitignore" | ".dockerignore" => {
            Family::Hash
        }
        "cmakelists" => Family::Cmake,
        "rakefile" | "gemfile" | "podfile" | "vagrantfile" | "fastfile" | "brewfile" => {
            Family::Ruby
        }
        "jenkinsfile" => Family::Groovy,
        _ => return None,
    })
}

/// The family of a lower-case file extension.
fn family_of_extension(extension: &str) -> Option<Family> {
    Some(match extension {
        "java" => Family::CLike,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => Family::Cpp,
        "cs" => Family::Csharp,
        "d" => Family::Dlang,
        "v" => Family::Vlang,
        "kt" | "kts" | "scala" | "sc" => Family::CNested,
        "swift" | "swiftinterface" => Family::Swift,
        "proto" | "css" | "scss" | "less" | "json" | "jsonc" | "json5" => Family::CQuoted,
        "groovy" | "gradle" => Family::Groovy,
        "dart" => Family::Dart,
        "zig" => Family::Zig,
        "gleam" => Family::Gleam,
        "blood" => Family::Blood,
        "php" => Family::Php,
        "sh" | "bash" | "zsh" | "ksh" | "fish" | "awk" | "yaml" | "yml" | "rst" | "txt" | "mk"
        | "mak" | "make" | "dockerfile" | "containerfile" | "env" | "conf" | "cfg"
        | "properties" | "just" => Family::Hash,
        "toml" | "graphql" | "gql" | "bzl" | "bazel" | "star" => Family::Toml,
        "ps1" | "psm1" | "psd1" => Family::Powershell,
        "cmake" => Family::Cmake,
        "ex" | "exs" => Family::Elixir,
        "r" => Family::R,
        "pl" | "pm" => Family::Perl,
        "md" | "markdown" | "mdx" => Family::Markdown,
        "rb" | "rake" | "gemspec" | "ru" | "cr" => Family::Ruby,
        "erl" | "hrl" => Family::Erlang,
        "hs" | "elm" | "purs" => Family::Haskell,
        "lua" => Family::Lua,
        "sql" => Family::Sql,
        "clj" | "cljs" | "cljc" | "edn" | "lisp" | "scm" | "rkt" => Family::Lisp,
        "el" => Family::Elisp,
        "ml" | "mli" => Family::Ocaml,
        "fs" | "fsi" | "fsx" => Family::Fsharp,
        "html" | "htm" | "xml" | "svg" => Family::Markup,
        _ => return None,
    })
}

/// The part of a file name that [`family_of`] looks up: up to the first dot,
/// not counting a leading one, so that `Dockerfile.dev` and `.env.local` are
/// known by name.
#[must_use]
pub fn name_stem(name: &str) -> &str {
    let end = name
        .char_indices()
        .skip(1)
        .find(|(_, c)| *c == '.')
        .map_or(name.len(), |(at, _)| at);
    &name[..end]
}

/// The family of a file, from its lower-case [`name_stem`] or else its
/// lower-case extension. Any other file uses [`Family::Fallback`].
#[must_use]
pub fn family_of(stem: Option<&str>, extension: Option<&str>) -> Family {
    stem.and_then(family_of_name)
        .or_else(|| extension.and_then(family_of_extension))
        .unwrap_or(Family::Fallback)
}

/// A heredoc's end marker, and whether blanks may precede it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tag {
    name: String,
    indented: bool,
}

/// An open block comment or raw text.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Block {
    Rule(BlockRule),
    /// Raw text with this closer.
    Raw(String),
}

impl Block {
    fn closer(&self) -> &str {
        match self {
            Self::Rule(rule) => rule.closer,
            Self::Raw(closer) => closer,
        }
    }
}

/// Scanner state. `skip` counts characters still to consume.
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
    /// In a literal of Blood that ends this many characters from here, the ends
    /// of lines included.
    Long(usize),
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
    Heredoc(Vec<Tag>),
}

fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r')
}

fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The first character of `text` and the rest.
fn split_first(text: &str) -> Option<(char, &str)> {
    let mut chars = text.chars();
    let c = chars.next()?;
    Some((c, chars.as_str()))
}

/// The longest prefix of `text` whose characters satisfy `keep`.
fn take_while(text: &str, keep: impl Fn(char) -> bool) -> &str {
    &text[..text.find(|c| !keep(c)).unwrap_or(text.len())]
}

/// Characters up to and including the `quote` that closes a string on this
/// line, honouring backslash escapes.
fn string_close(quote: char, text: &str) -> Option<usize> {
    let mut chars = text.chars();
    let mut count = 0;
    while let Some(c) = chars.next() {
        count += 1;
        if c == '\\' && chars.next().is_some() {
            count += 1;
        } else if c == quote {
            return Some(count);
        }
    }
    None
}

/// The same for a verbatim string, where a doubled quote is a quote.
fn verbatim_close(text: &str) -> Option<usize> {
    let mut chars = text.chars().peekable();
    let mut count = 0;
    while let Some(c) = chars.next() {
        count += 1;
        if c == '"' {
            if chars.next_if_eq(&'"').is_none() {
                return Some(count);
            }
            count += 1;
        }
    }
    None
}

/// The same for SQL, where some dialects escape with `\` and others do not. A
/// quote after a `\` closes the string when the quotes left on the line pair
/// up, as after `'\'` in `ESCAPE '\' AND x = 'y'`, but not in `'it\'s'`.
fn sql_close(text: &str) -> Option<usize> {
    let plain = text.chars().position(|c| c == '\'')? + 1;
    let escaped = string_close('\'', text).unwrap_or(plain);
    // Count the quotes only when the two readings differ.
    let raw = escaped == plain || text.chars().skip(plain).filter(|c| *c == '\'').count() % 2 == 0;
    Some(if raw { plain } else { escaped })
}

/// Closing distance of a character literal: one character, or an escape of at
/// most ten characters after the backslash and its first character.
fn char_close(quote: char, text: &str) -> Option<usize> {
    let mut chars = text.chars();
    let (first, second) = (chars.next()?, chars.next()?);
    if first == '\\' {
        return chars.take(10).position(|c| c == quote).map(|at| at + 3);
    }
    (first != quote && second == quote).then_some(2)
}

/// Characters after the prefix `c` that belong to a character literal. Only
/// those that could be misread matter.
fn char_literal(rules: &Rules, c: char, rest: &str) -> Option<usize> {
    if rules.char_prefix != Some(c) {
        return None;
    }
    match split_first(rest)? {
        ('\\', more) if !more.is_empty() => Some(if c == '\\' { 1 } else { 2 }),
        ('"' | '\'', _) => Some(1),
        _ => None,
    }
}

/// What an interpolated string is inside of.
#[derive(Debug, Clone, Copy)]
enum Frame {
    /// A string, and whether it has holes.
    Str(char, bool),
    /// A hole, inside this many brackets of its own.
    Hole(usize),
}

impl Hole {
    fn brackets(self) -> (char, char) {
        if self.opener.ends_with('(') {
            ('(', ')')
        } else {
            ('{', '}')
        }
    }

    /// Updates the frames, innermost last, for the character `c`, and returns
    /// how many characters to skip after it.
    fn step(self, rules: &Rules, frames: &mut Vec<Frame>, c: char, text: &str) -> usize {
        let rest = &text[c.len_utf8()..];
        let (open, close) = self.brackets();
        match frames.last_mut() {
            None => return 0,
            Some(Frame::Str(quote, holes)) => {
                if *holes && self.dollar && text.starts_with("{{") {
                    return 1;
                } else if *holes && text.starts_with(self.opener) {
                    frames.push(Frame::Hole(0));
                    return self.opener.len() - 1;
                } else if c == '\\' {
                    return 1;
                } else if c == *quote {
                    frames.pop();
                }
            }
            Some(Frame::Hole(depth)) => {
                if let Some(left) = char_literal(rules, c, rest) {
                    return left;
                } else if self.dollar && text.starts_with("$\"") {
                    frames.push(Frame::Str('"', true));
                    return 1;
                } else if c == '"' {
                    frames.push(Frame::Str('"', !self.dollar));
                } else if c == '\'' {
                    match rules.single {
                        QuoteMode::String => frames.push(Frame::Str('\'', self.single)),
                        QuoteMode::Character => return char_close('\'', rest).unwrap_or(0),
                        QuoteMode::None => {}
                    }
                } else if c == close {
                    match depth.checked_sub(1) {
                        Some(outer) => *depth = outer,
                        None => {
                            frames.pop();
                        }
                    }
                } else if c == open {
                    *depth += 1;
                }
            }
        }
        0
    }

    /// Characters of `text` after which every frame has closed.
    fn close(self, rules: &Rules, innermost: Frame, text: &str) -> Option<usize> {
        let mut frames = vec![innermost];
        let mut skip = 0;
        for (count, (at, c)) in text.char_indices().enumerate() {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            skip = self.step(rules, &mut frames, c, &text[at..]);
            if frames.is_empty() {
                return Some(count + 1);
            }
        }
        None
    }
}

/// The hole that strings closed by `quote` have.
fn hole_of(rules: &Rules, quote: char) -> Option<Hole> {
    rules
        .hole
        .filter(|hole| !hole.dollar && (quote != '\'' || hole.single))
}

/// Closing distance of an ordinary string. When its holes do not close on the
/// line it is read without them.
fn quoted_close(rules: &Rules, hole: Option<Hole>, quote: char, text: &str) -> Option<usize> {
    hole.and_then(|hole| hole.close(rules, Frame::Str(quote, true), text))
        .or_else(|| string_close(quote, text))
}

/// Length of the hole at the start of `text`, when it closes on this line.
fn hole_length(rules: &Rules, quote: char, text: &str) -> Option<usize> {
    let hole = hole_of(rules, quote)?;
    let body = text.strip_prefix(hole.opener)?;
    Some(hole.opener.len() + hole.close(rules, Frame::Hole(0), body)?)
}

/// Distance to the closing quote when `c` opens a string on this line.
fn opens_string(rules: &Rules, c: char, rest: &str) -> Option<usize> {
    match c {
        '"' => quoted_close(rules, hole_of(rules, '"'), '"', rest),
        '\'' => match rules.single {
            QuoteMode::String if rules.raw_close => sql_close(rest),
            QuoteMode::String => quoted_close(rules, hole_of(rules, '\''), '\'', rest),
            QuoteMode::Character => char_close('\'', rest),
            QuoteMode::None => None,
        },
        '`' if rules.rune => char_close('`', rest),
        '$' => {
            let hole = rules.hole.filter(|hole| hole.dollar)?;
            let body = rest.strip_prefix('"')?;
            if body.starts_with("\"\"") {
                return None;
            }
            quoted_close(rules, Some(hole), '"', body).map(|left| left + 1)
        }
        _ => None,
    }
}

/// What a literal of Blood is inside of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Piece {
    /// `"..."`.
    Str,
    /// `"""`, which closes at the last three quotes of a run.
    Triple,
    /// `${...}`, inside this many brackets of its own.
    Hole(usize),
}

/// Reads the string literals of Blood in a text:
///
/// - `"..."` and `"""` have escapes, `$$` for a dollar, and expressions `${...}`
///   that may hold any other literal;
/// - `r"..."` and `r#"..."#` have none of them;
/// - `b"..."` has escapes only.
///
/// All of them may span lines. A letter is a prefix only at the start of a name:
/// `tr"..."` calls `tr.begin` with an ordinary string.
struct Literals<'t> {
    text: &'t str,
    /// Where the strings that were met end, by the place after their opening
    /// quotes. Without it, text full of unclosed strings takes quadratic time.
    ends: HashMap<(usize, bool), Option<usize>>,
    /// The first place that has no closing quote with this many `#` ahead.
    unclosed: HashMap<usize, usize>,
}

impl<'t> Literals<'t> {
    fn new(text: &'t str) -> Self {
        Self {
            text,
            ends: HashMap::new(),
            unclosed: HashMap::new(),
        }
    }

    /// The end of the `r"..."`, `r#"..."#` or `b"..."` that starts at `at`, and
    /// whether it has a `#`.
    fn prefixed(&mut self, at: usize) -> Option<(usize, bool)> {
        let (prefix, rest) = split_first(&self.text[at..])?;
        if !matches!(prefix, 'r' | 'b') || self.text[..at].ends_with(is_name) {
            return None;
        }
        if prefix == 'b' {
            let body = rest.strip_prefix('"')?;
            let left = string_close('"', body)?;
            return Some((at + 2 + bytes(body, left), false));
        }
        let hashes = take_while(rest, |c| c == '#').len();
        let start = at + 1 + hashes + 1;
        if !rest[hashes..].starts_with('"')
            || self
                .unclosed
                .get(&hashes)
                .is_some_and(|from| *from <= start)
        {
            return None;
        }
        let closer = format!("\"{}", "#".repeat(hashes));
        let Some(len) = self.text[start..].find(&closer) else {
            self.unclosed.insert(hashes, start);
            return None;
        };
        Some((start + len + closer.len(), hashes > 0))
    }

    /// The end of the string whose text starts at `start`, after its opening
    /// quotes.
    fn quoted(&mut self, triple: bool, start: usize) -> Option<usize> {
        if let Some(end) = self.ends.get(&(start, triple)) {
            return *end;
        }
        let open = |triple| if triple { Piece::Triple } else { Piece::Str };
        let mut pieces = vec![(open(triple), start)];
        let mut at = start;
        let end = loop {
            let Some((piece, opened)) = pieces.last_mut() else {
                break Some(at);
            };
            let Some((c, rest)) = split_first(&self.text[at..]) else {
                break None;
            };
            let next = at + c.len_utf8();
            let closes = match piece {
                Piece::Str => (c == '"').then_some(next),
                Piece::Triple => {
                    (c == '"' && rest.starts_with("\"\"") && !rest[2..].starts_with('"'))
                        .then_some(next + 2)
                }
                Piece::Hole(depth) => {
                    if let Some((end, _)) = self.prefixed(at) {
                        at = end;
                        continue;
                    }
                    at = next;
                    match c {
                        '"' => {
                            let triple = rest.starts_with("\"\"");
                            at += if triple { 2 } else { 0 };
                            match self.ends.get(&(at, triple)) {
                                Some(Some(end)) => at = *end,
                                Some(None) => break None,
                                None => pieces.push((open(triple), at)),
                            }
                        }
                        '\'' => at += bytes(rest, char_close('\'', rest).unwrap_or(0)),
                        '{' => *depth += 1,
                        '}' if *depth > 0 => *depth -= 1,
                        '}' => {
                            pieces.pop();
                        }
                        _ => {}
                    }
                    continue;
                }
            };
            if let Some(end) = closes {
                self.ends
                    .insert((*opened, *piece == Piece::Triple), Some(end));
                pieces.pop();
                at = end;
                continue;
            }
            at = next;
            if c == '\\' || (c == '$' && rest.starts_with(['$', '{'])) {
                if c == '$' && rest.starts_with('{') {
                    pieces.push((Piece::Hole(0), next));
                }
                at += bytes(rest, 1);
            }
        };
        if end.is_none() {
            for (piece, opened) in pieces {
                if !matches!(piece, Piece::Hole(_)) {
                    self.ends.insert((opened, piece == Piece::Triple), None);
                }
            }
        }
        end
    }

    /// The end of the literal that starts at `at`, and whether its text is blank
    /// even when it ends on its line.
    fn at(&mut self, at: usize) -> Option<(usize, bool)> {
        let text = &self.text[at..];
        if !text.starts_with('"') {
            return self.prefixed(at);
        }
        if text.starts_with("\"\"\"")
            && let Some(end) = self.quoted(true, at + 3)
        {
            return Some((end, true));
        }
        Some((self.quoted(false, at + 1)?, false))
    }
}

/// How many bytes the first `count` characters of `text` have.
fn bytes(text: &str, count: usize) -> usize {
    text.chars().take(count).map(char::len_utf8).sum()
}

/// Length of the exception at the start of `text`.
fn exception_len(rules: &Rules, text: &str) -> Option<usize> {
    rules
        .exceptions
        .iter()
        .find(|exception| text.starts_with(**exception))
        .map(|exception| exception.len())
}

fn has_marker(rules: &Rules, text: &str) -> bool {
    exception_len(rules, text).is_none()
        && rules
            .line_markers
            .iter()
            .any(|marker| text.starts_with(marker))
}

/// The closer of a long bracket at the start of `text`, and the length of its
/// opener.
fn long_bracket(text: &str) -> Option<(String, usize)> {
    let level = take_while(text.strip_prefix('[')?, |c| c == '=').len();
    text[1 + level..]
        .starts_with('[')
        .then(|| (format!("]{}]", "=".repeat(level)), level + 2))
}

/// The closing delimiter of a raw text that opens at the start of `text`, and
/// the length of its opener.
fn opens_raw(style: RawStyle, text: &str) -> Option<(String, usize)> {
    match style {
        RawStyle::None => None,
        RawStyle::Long(marker) => match text.strip_prefix(marker) {
            Some(rest) => long_bracket(rest).map(|(closer, len)| (closer, marker.len() + len)),
            None => long_bracket(text),
        },
        RawStyle::Pipe => {
            let rest = text.strip_prefix('{')?;
            let id = take_while(rest, |c| c.is_ascii_lowercase() || c == '_');
            rest[id.len()..]
                .starts_with('|')
                .then(|| (format!("|{id}}}"), id.len() + 2))
        }
        RawStyle::Paren => {
            let rest = text.strip_prefix(['R', 'r'])?.strip_prefix('"')?;
            let id = take_while(rest, |c| is_name(c) || c == '-');
            rest[id.len()..]
                .starts_with('(')
                .then(|| (format!("){id}\""), id.len() + 3))
        }
        RawStyle::Hash => {
            let hashes = take_while(text, |c| c == '#');
            let rest = &text[hashes.len()..];
            let quotes = if rest.starts_with("\"\"\"") {
                "\"\"\""
            } else {
                "\""
            };
            (!hashes.is_empty() && rest.starts_with(quotes))
                .then(|| (format!("{quotes}{hashes}"), hashes.len() + quotes.len()))
        }
        RawStyle::Quotes => {
            let quotes = take_while(text, |c| c == '"');
            (quotes.len() >= 3).then(|| (quotes.to_owned(), quotes.len()))
        }
    }
}

/// The body of a verbatim string and the length of its prefix.
fn verbatim_body<'t>(rules: &Rules, text: &'t str) -> Option<(usize, &'t str)> {
    if !rules.verbatim {
        return None;
    }
    ["@\"", "@$\""]
        .into_iter()
        .find_map(|prefix| Some((prefix.len(), text.strip_prefix(prefix)?)))
}

/// The closer of a sigil, and the length of its name and opening delimiter,
/// after its `~`.
fn opens_sigil(rules: &Rules, c: char, rest: &str) -> Option<(char, usize)> {
    let name = take_while(rest, |c| c.is_ascii_alphabetic()).len();
    if !rules.sigils || c != '~' || name == 0 {
        return None;
    }
    let closer = match rest[name..].chars().next()? {
        '/' => '/',
        '|' => '|',
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        _ => return None,
    };
    Some((closer, name + 1))
}

/// Tail of a delimiter of which `skip` characters remain.
fn tail(skip: usize) -> State {
    if skip == 0 {
        State::Code
    } else {
        State::Closing(skip)
    }
}

fn long_next(left: usize) -> State {
    if left == 0 {
        State::Code
    } else {
        State::Long(left)
    }
}

fn str_next(left: usize) -> State {
    if left == 0 {
        State::Code
    } else {
        State::Str(left)
    }
}

/// Characters to skip after `c` in a block comment that holds tokens.
fn block_token(rules: &Rules, text: &str) -> Option<usize> {
    if !rules.tokens_in_blocks {
        return None;
    }
    if let Some(len) = exception_len(rules, text) {
        return Some(len - 1);
    }
    match split_first(text)? {
        ('"', rest) => string_close('"', rest),
        ('\'', rest) => char_close('\'', rest),
        _ => None,
    }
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

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'' | '`')
}

/// The name at the start of `text`.
fn bare_tag(text: &str) -> Option<&str> {
    let name = take_while(text, is_name);
    name.starts_with(|c: char| !c.is_ascii_digit())
        .then_some(name)
}

/// A heredoc tag: a name, or any text in quotes.
fn tag_name(text: &str) -> Option<&str> {
    let (quote, rest) = split_first(text)?;
    if !is_quote(quote) {
        return bare_tag(text);
    }
    let (name, _) = rest.split_once(quote)?;
    (!name.is_empty() && !name.ends_with(is_blank)).then_some(name)
}

/// The tag of a heredoc that starts at `text`.
fn heredoc_tag(heredocs: Heredocs, text: &str) -> Option<Tag> {
    let (name, indented) = match heredocs {
        Heredocs::None => return None,
        Heredocs::Php => {
            let rest = text.strip_prefix("<<<")?.trim_start_matches(is_blank);
            (bare_tag(rest.strip_prefix(is_quote).unwrap_or(rest))?, true)
        }
        Heredocs::Ruby => {
            let rest = text.strip_prefix("<<")?;
            match rest.strip_prefix(['~', '-']) {
                Some(rest) => (tag_name(rest)?, true),
                None => (tag_name(rest)?, false),
            }
        }
        Heredocs::Perl => {
            let rest = text.strip_prefix("<<")?;
            let indented = rest.starts_with('~');
            let rest = rest.strip_prefix('~').unwrap_or(rest);
            let quoted = rest.trim_start_matches(is_blank);
            let tag = if quoted.starts_with(is_quote) {
                quoted
            } else {
                rest
            };
            (tag_name(tag)?, indented)
        }
    };
    let name = name.to_owned();
    Some(Tag { name, indented })
}

/// The text that a line can close a heredoc with, by [`Tag::indented`].
fn closing_name(heredocs: Heredocs, indented: bool, line: &str) -> &str {
    let line = if indented {
        line.trim_start_matches(is_blank)
    } else {
        line
    };
    match heredocs {
        Heredocs::Php => take_while(line, is_name),
        _ => line.trim_end_matches(is_blank),
    }
}

/// Where a word occurs in the file: line numbers and byte columns in order.
type Positions = Vec<(usize, usize)>;

/// One file under its family's rules. What lies ahead of a character is looked
/// up in an index of the whole file, built once per word.
struct Scanner<'a> {
    rules: Rules,
    lines: &'a [&'a str],
    /// The whole text, for a family with [`Rules::literals`].
    literals: RefCell<Literals<'a>>,
    /// Where each line starts in it.
    starts: Vec<usize>,
    words: RefCell<HashMap<String, Positions>>,
    /// The last line that closes a heredoc of each name, not indented and
    /// indented.
    closing_lines: OnceCell<[HashMap<&'a str, usize>; 2]>,
}

/// A character of the file: its line, its byte column, and the line's text.
#[derive(Clone, Copy)]
struct Place<'a> {
    line: usize,
    at: usize,
    text: &'a str,
}

impl<'a> Place<'a> {
    /// The text from the character to the end of its line.
    fn here(self) -> &'a str {
        &self.text[self.at..]
    }
}

impl<'a> Scanner<'a> {
    /// `text` is `lines` joined, if the family's literals are read from it.
    fn new(rules: Rules, lines: &'a [&'a str], text: &'a str) -> Self {
        Self {
            rules,
            lines,
            literals: RefCell::new(Literals::new(text)),
            starts: lines
                .iter()
                .scan(0, |next, line| {
                    let start = *next;
                    *next += line.len() + 1;
                    Some(start)
                })
                .collect(),
            words: RefCell::default(),
            closing_lines: OnceCell::new(),
        }
    }

    /// How often `word` occurs from byte `at` of `line` on.
    fn ahead(&self, word: &str, line: usize, at: usize) -> usize {
        let mut words = self.words.borrow_mut();
        if !words.contains_key(word) {
            let step = word.chars().next().map_or(1, char::len_utf8);
            let mut positions = Vec::new();
            for (number, text) in self.lines.iter().enumerate() {
                let mut from = 0;
                // Occurrences may overlap.
                while let Some(found) = text[from..].find(word) {
                    positions.push((number, from + found));
                    from += found + step;
                }
            }
            words.insert(word.to_owned(), positions);
        }
        let positions = &words[word];
        positions.len() - positions.partition_point(|place| *place < (line, at))
    }

    /// Whether a line after `line` closes the heredoc.
    fn heredoc_closes(&self, tag: &Tag, line: usize) -> bool {
        let heredocs = self.rules.heredocs;
        let last = self.closing_lines.get_or_init(|| {
            [false, true].map(|indented| {
                self.lines
                    .iter()
                    .enumerate()
                    .map(|(number, text)| (closing_name(heredocs, indented, text), number))
                    .collect()
            })
        });
        last[usize::from(tag.indented)]
            .get(tag.name.as_str())
            .is_some_and(|last| *last > line)
    }

    /// The state that awaits the heredocs with these tags after `line`. A tag
    /// that no later line closes opens none: `1 <<BITS` is a shift.
    fn awaits(&self, mut tags: Vec<Tag>, line: usize) -> State {
        let open = tags.iter().position(|tag| self.heredoc_closes(tag, line));
        match open {
            Some(first) => State::Heredoc(tags.split_off(first)),
            None => State::Code,
        }
    }

    /// The block comment or raw text that opens here, and the length of its
    /// opener. It opens only when its closer is ahead.
    fn opens_block(&self, place: Place) -> Option<(Block, usize)> {
        let (rules, text) = (&self.rules, place.here());
        let terminated =
            |closer: &str, len: usize| self.ahead(closer, place.line, place.at + len) > 0;
        if let Some((closer, len)) = opens_raw(rules.raw, text)
            && terminated(&closer, len)
        {
            return Some((Block::Raw(closer), len));
        }
        let glued = rules.loose_blocks && place.text[..place.at].ends_with(not_blank);
        if glued || exception_len(rules, text).is_some() {
            return None;
        }
        rules
            .blocks
            .iter()
            .find(|rule| {
                text.starts_with(rule.opener)
                    && (rule.to_end || terminated(rule.closer, rule.opener.len()))
            })
            .map(|rule| (Block::Rule(*rule), rule.opener.len()))
    }

    fn opens_triple(&self, place: Place) -> bool {
        let (rules, text) = (&self.rules, place.here());
        rules.triple != Triple::None
            && [("\"\"\"", true), ("'''", rules.single == QuoteMode::String)]
                .into_iter()
                .any(|(quotes, quoted)| {
                    quoted
                        && text.starts_with(quotes)
                        && self.ahead(quotes, place.line, place.at + 3) > 0
                })
    }

    /// The literal of Blood that starts here. An `r"..."`, `b"..."` or `"..."` is
    /// kept when it ends on this line.
    fn opens_literal(&self, place: Place, c: char) -> Option<(State, bool)> {
        if !self.rules.literals || !matches!(c, '"' | 'r' | 'b') {
            return None;
        }
        let mut literals = self.literals.borrow_mut();
        let at = self.starts[place.line] + place.at;
        let (end, blank) = literals.at(at)?;
        let rest = &literals.text[at + 1..end];
        let left = rest.chars().count();
        Some(if blank || rest.contains('\n') {
            (State::Long(left), false)
        } else {
            (str_next(left), true)
        })
    }

    /// A string that may go on after this line. It opens only when its closing
    /// quote is ahead.
    fn opens_text(&self, place: Place, c: char, rest: &str) -> Option<State> {
        let rules = &self.rules;
        let (quote, escapes, skip) = match opens_sigil(rules, c, rest) {
            Some((closer, len)) => (closer, true, len),
            None => {
                let (quote, escapes) = rules.spans.iter().find(|(quote, _)| *quote == c)?;
                (*quote, *escapes, 0)
            }
        };
        let from = place.at + c.len_utf8() + skip;
        (self.ahead(quote.encode_utf8(&mut [0; 4]), place.line, from) > 0).then_some(State::Text {
            quote,
            escapes,
            skip,
        })
    }

    /// A character of code: the next state, and whether the character is kept.
    fn step_code(&self, place: Place, c: char) -> (State, bool) {
        let (rules, text) = (&self.rules, place.here());
        let rest = &text[c.len_utf8()..];
        if let Some((open, len)) = self.opens_block(place) {
            let (depth, skip) = (0, len - 1);
            return (State::Block { open, depth, skip }, false);
        }
        if has_marker(rules, text) || rules.line_strings.iter().any(|m| text.starts_with(m)) {
            return (State::Line, false);
        }
        if let Some((len, body)) = verbatim_body(rules, text) {
            return if let Some(left) = verbatim_close(body) {
                (str_next(len - 1 + left), true)
            } else if self.ahead("\"", place.line, place.at + len) > 0 {
                let (quote, escapes, skip) = ('"', false, len - 1);
                let state = State::Text {
                    quote,
                    escapes,
                    skip,
                };
                (state, false)
            } else {
                (State::Code, true)
            };
        }
        if let Some(found) = self.opens_literal(place, c) {
            return found;
        }
        if self.opens_triple(place) {
            return (State::Triple { quote: c, skip: 2 }, false);
        }
        let literal = char_literal(rules, c, rest).or_else(|| opens_string(rules, c, rest));
        if let Some(left) = literal {
            return (str_next(left), true);
        }
        match self.opens_text(place, c, rest) {
            Some(state) => (state, false),
            None => (State::Code, true),
        }
    }

    /// A character of a block comment. An opener inside it nests only while
    /// enough closers are left to close every level.
    fn step_block(&self, place: Place, open: Block, depth: usize) -> State {
        let text = place.here();
        let (depth, skip) = if let Some(skip) = block_token(&self.rules, text) {
            (depth, skip)
        } else if text.starts_with(open.closer()) {
            let skip = open.closer().len() - 1;
            match depth.checked_sub(1) {
                None => return tail(skip),
                Some(depth) => (depth, skip),
            }
        } else {
            match &open {
                Block::Rule(rule)
                    if rule.nested
                        && text.starts_with(rule.opener)
                        && self.ahead(rule.closer, place.line, place.at + rule.opener.len())
                            > depth + 1 =>
                {
                    (depth + 1, rule.opener.len() - 1)
                }
                _ => (depth, 0),
            }
        };
        State::Block { open, depth, skip }
    }

    /// Characters to skip after `c` in triple-quoted text, or `None` when the
    /// closing quotes start here. The last three quotes of a run close it.
    fn step_triple(&self, quote: char, c: char, text: &str) -> Option<usize> {
        if let Some(len) = hole_length(&self.rules, quote, text) {
            return Some(len - 1);
        }
        if self.rules.triple == Triple::Escaped && c == '\\' {
            return Some(1);
        }
        let run = text.chars().take(4).take_while(|c| *c == quote).count();
        (run != 3).then_some(0)
    }

    /// The same for a string that spans lines. A doubled quote is text: that
    /// is how SQL and verbatim strings write one, and elsewhere it is not
    /// valid code.
    fn step_text(&self, quote: char, escapes: bool, c: char, text: &str) -> Option<usize> {
        if let Some(len) = hole_length(&self.rules, quote, text) {
            return Some(len - 1);
        }
        if escapes && c == '\\' {
            return Some(1);
        }
        if c != quote {
            return Some(0);
        }
        (matches!(quote, '"' | '\'') && text[1..].starts_with(quote)).then_some(1)
    }

    /// One character: the next state, and whether the character is kept
    /// (`true`) or blanked.
    fn step(&self, state: State, place: Place, c: char) -> (State, bool) {
        let next = match state {
            State::Code => return self.step_code(place, c),
            State::Str(left) => return (str_next(left.saturating_sub(1)), true),
            State::Closing(skip) => tail(skip.saturating_sub(1)),
            State::Long(left) => long_next(left.saturating_sub(1)),
            State::Block { open, depth, skip } => match skip.checked_sub(1) {
                Some(skip) => State::Block { open, depth, skip },
                None => self.step_block(place, open, depth),
            },
            State::Triple { quote, skip } => match skip.checked_sub(1) {
                Some(skip) => State::Triple { quote, skip },
                None => match self.step_triple(quote, c, place.here()) {
                    Some(skip) => State::Triple { quote, skip },
                    None => tail(2),
                },
            },
            State::Text {
                quote,
                escapes,
                skip,
            } => {
                let skip = match skip.checked_sub(1) {
                    Some(skip) => Some(skip),
                    None => self.step_text(quote, escapes, c, place.here()),
                };
                match skip {
                    Some(skip) => State::Text {
                        quote,
                        escapes,
                        skip,
                    },
                    None => State::Code,
                }
            }
            State::Line | State::Section | State::Ended | State::Heredoc(_) => state,
        };
        (next, false)
    }

    /// The state after a line that is blank as a whole; the state itself for a
    /// line that is read character by character.
    fn whole_line(&self, state: State, number: usize, line: &str) -> Result<State, State> {
        let sections = self.rules.sections;
        match state {
            State::Section if closes_section(sections, line) => Ok(State::Code),
            State::Ended | State::Section => Ok(state),
            State::Heredoc(mut tags) => {
                let closes = tags.first().is_none_or(|tag| {
                    closing_name(self.rules.heredocs, tag.indented, line) == tag.name
                });
                if closes {
                    tags = tags.split_off(1.min(tags.len()));
                    return Ok(self.awaits(tags, number));
                }
                Ok(State::Heredoc(tags))
            }
            State::Code if opens_section(sections, line) => Ok(State::Section),
            State::Code if ends_code(sections, line) => Ok(State::Ended),
            _ => Err(state),
        }
    }

    /// The state entering the next line, given the tags of the heredocs that
    /// start there. Kept strings and line comments end with their line.
    fn carry(&self, state: State, tags: Vec<Tag>, number: usize) -> State {
        let skip = 0;
        match state {
            State::Block { open, depth, .. } => State::Block { open, depth, skip },
            State::Triple { quote, .. } => State::Triple { quote, skip },
            State::Text { quote, escapes, .. } => State::Text {
                quote,
                escapes,
                skip,
            },
            State::Section | State::Ended | State::Heredoc(_) => state,
            // The end of the line is one of its characters.
            State::Long(left) if left > 1 => State::Long(left - 1),
            State::Code | State::Long(_) | State::Str(_) | State::Line | State::Closing(_) => {
                self.awaits(tags, number)
            }
        }
    }

    /// The state at the top of the file.
    fn start_state(&self) -> State {
        match self.rules.template {
            Some(rule) if self.ahead(rule.closer, 0, 0) > 0 => State::Block {
                open: Block::Rule(rule),
                depth: 0,
                skip: 0,
            },
            _ => State::Code,
        }
    }

    fn scan_line(&self, state: State, number: usize, text: &'a str) -> (String, State) {
        let mut state = match self.whole_line(state, number, text) {
            Ok(next) => return (" ".repeat(text.chars().count()), next),
            Err(state) => state,
        };
        let mut out = String::with_capacity(text.len());
        let mut tags = Vec::new();
        // Blanks the rest of the line without changing how it is read.
        let mut cut = false;
        for (at, c) in text.char_indices() {
            let place = Place {
                line: number,
                at,
                text,
            };
            match state {
                State::Code => tags.extend(heredoc_tag(self.rules.heredocs, place.here())),
                State::Str(_) => cut |= has_marker(&self.rules, place.here()),
                _ => {}
            }
            let (next, keep) = self.step(state, place, c);
            state = next;
            out.push(if keep && !cut { c } else { ' ' });
        }
        (out, self.carry(state, tags, number))
    }
}

/// Blank the comments, triple-quoted text and strings that span lines of
/// `lines`, the lines of a whole file in order. Returns one line per input
/// line, with every kept character in its original column.
#[must_use]
pub fn scan_text(family: Family, lines: &[&str]) -> Vec<String> {
    let rules = rules_of(family);
    let text = if rules.literals {
        lines.join("\n")
    } else {
        String::new()
    };
    let scanner = Scanner::new(rules, lines, &text);
    let mut state = scanner.start_state();
    let mut scanned = Vec::with_capacity(lines.len());
    for (number, line) in lines.iter().enumerate() {
        let (out, next) = scanner.scan_line(state, number, line);
        scanned.push(out);
        state = next;
    }
    scanned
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
/// nothing. An interpolated string is one literal, its expressions included.
#[must_use]
pub fn string_span_at(family: Family, text: &str, at: usize) -> Option<Span> {
    span_at(family, text, at, &mut None)
}

/// `literals` are those met on the line of the last call, for the next one.
fn span_at<'t>(
    family: Family,
    text: &'t str,
    at: usize,
    literals: &mut Option<Literals<'t>>,
) -> Option<Span> {
    let quote = *text.as_bytes().get(at)?;
    if !matches!(quote, b'"' | b'\'' | b'`') {
        return None;
    }
    let rules = rules_of(family);
    // `?"`, `$"` and `\\"` are character literals.
    let before = |back: usize| Some(char::from(text.as_bytes()[at.checked_sub(back)?]));
    if rules.char_prefix.is_some()
        && before(1) == rules.char_prefix
        && before(2) != rules.char_prefix
    {
        return None;
    }
    let content_start = at + 1;
    let line = text[content_start..].split('\n').next().unwrap_or_default();
    let verbatim = before(1) == Some('@') || (before(1) == Some('$') && before(2) == Some('@'));
    if rules.literals && quote == b'"' {
        let prefixed = matches!(before(1), Some('r' | 'b')) && !before(2).is_some_and(is_name);
        let text = &text[..content_start + line.len()];
        let literals = match literals {
            Some(met) if met.text.len() == text.len() => met,
            _ => literals.insert(Literals::new(text)),
        };
        if let Some((end, false)) = literals.at(at - usize::from(prefixed)) {
            return Some(Span {
                content_start,
                content_end: end - 1,
                quote,
            });
        }
    }
    let close = if quote == b'"' && rules.verbatim && verbatim {
        verbatim_close(line)
    } else if quote == b'"' && before(1) == Some('$') {
        let hole = rules.hole.filter(|hole| hole.dollar);
        quoted_close(&rules, hole.or(hole_of(&rules, '"')), '"', line)
    } else {
        opens_string(&rules, char::from(quote), line)
    };
    let is_string = quote == b'"' || (quote == b'\'' && rules.single == QuoteMode::String);
    if close.is_none() && !is_string {
        return None;
    }
    let content_end = close.map_or(text[content_start..].len().min(line.len()), |close| {
        line.char_indices()
            .nth(close - 1)
            .map_or(line.len(), |(at, _)| at)
    });
    Some(Span {
        content_start,
        content_end: content_start + content_end,
        quote,
    })
}

/// Every string literal in already scanned `text`.
#[must_use]
pub fn string_spans(family: Family, text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut literals = None;
    let mut at = 0;
    while at < text.len() {
        if let Some(span) = span_at(family, text, at, &mut literals) {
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

    fn contents(family: Family, text: &str) -> Vec<&str> {
        string_spans(family, text)
            .iter()
            .map(|span| &text[span.content_start..span.content_end])
            .collect()
    }

    #[test]
    fn spans_cover_strings_and_stop_at_the_line_end() {
        let text = "a(\"x\") 'y' \"open é\nlabel";
        assert_eq!(contents(Family::CLike, text), ["x", "y", "open é"]);
    }

    #[test]
    fn primes_and_quoted_symbols_are_not_strings() {
        assert!(string_spans(Family::Haskell, "foldl' label xs'").is_empty());
        assert!(string_spans(Family::Lisp, "'label 'other").is_empty());
        assert_eq!(string_spans(Family::Erlang, "'label'").len(), 1);
        assert_eq!(string_spans(Family::CLike, "'\\u{1F600}' é").len(), 1);
        assert_eq!(contents(Family::Vlang, "`\"` x `\\``"), ["\"", "\\`"]);
        assert!(string_spans(Family::CLike, "`x`").is_empty());
    }

    #[test]
    fn an_interpolated_string_is_one_span() {
        for (family, text) in [
            (Family::CNested, "\"é ${a ?: \"*/*\"}\" x"),
            (Family::Swift, "\"\\(a ?? \"*/*\")\" x"),
            (Family::Csharp, "\"{a ?? \"*/*\"}\" x"),
            (Family::Dart, "'${a ?? '*/*'}' x"),
        ] {
            let text = if family == Family::Csharp {
                format!("${text}")
            } else {
                text.to_owned()
            };
            let spans = string_spans(family, &text);
            assert_eq!(spans.len(), 1, "{text}");
            assert_eq!(&text[spans[0].content_end + 1..], " x");
        }
    }

    #[test]
    fn files_are_known_by_the_start_of_their_name() {
        for (name, stem) in [
            ("Dockerfile.dev", "Dockerfile"),
            (".env.local", ".env"),
            ("Makefile", "Makefile"),
            ("a.b.c", "a"),
            ("", ""),
        ] {
            assert_eq!(name_stem(name), stem);
        }
    }

    /// The strings that each line still shows after the scan.
    fn scanned_strings(family: Family, lines: &[&str]) -> Vec<Vec<String>> {
        scan_text(family, lines)
            .iter()
            .map(|line| {
                let strings = contents(family, line);
                strings.into_iter().map(str::to_owned).collect()
            })
            .collect()
    }

    // What these literals mean was settled by compiling probes with blood 0.0.23.

    #[test]
    fn a_backslash_in_a_blood_raw_string_is_text() {
        for (line, strings) in [
            (r#"a(r"C:\", "m")"#, vec![r"C:\", "m"]),
            (r#"a(r"\", r"\\", "m")"#, vec![r"\", r"\\", "m"]),
            (r#"a(r"", "m")"#, vec!["", "m"]),
            (r#"a(r"${", "}")"#, vec!["${", "}"]),
            (r#"a(r"$x ${y}", "m")"#, vec!["$x ${y}", "m"]),
            // An ordinary string has escapes, and so has a byte string.
            (r#"a("C:\", "m")"#, vec![r#"C:\", "#, ")"]),
            (r#"a("say \"r\"", "m")"#, vec![r#"say \"r\""#, "m"]),
            (r#"a(b"\"", "m")"#, vec![r#"\""#, "m"]),
        ] {
            assert_eq!(scan_text(Family::Blood, &[line, "label"]), [line, "label"]);
            assert_eq!(contents(Family::Blood, line), strings, "{line}");
        }
    }

    #[test]
    fn a_byte_string_has_no_expressions() {
        for (line, strings) in [
            (r#"a(b"${", "}")"#, vec!["${", "}"]),
            (r#"a(b"\"${\"}", "m")"#, vec![r#"\"${\"}"#, "m"]),
            // An ordinary string has them.
            (r#"a("${b("}")}", "m")"#, vec![r#"${b("}")}"#, "m"]),
        ] {
            assert_eq!(contents(Family::Blood, line), strings, "{line}");
        }
    }

    /// `tr"..."` calls `tr.begin`: it is not a raw string.
    #[test]
    fn a_name_that_ends_in_the_prefix_is_not_a_prefix() {
        for (line, strings) in [
            (r#"a(tr"a\"b", "m")"#, vec![r#"a\"b"#, "m"]),
            (r#"a(_r"a\"b", "m")"#, vec![r#"a\"b"#, "m"]),
            (r#"a(br"a\"b", "m")"#, vec![r#"a\"b"#, "m"]),
            (r#"a(rb"${c("}")}", "m")"#, vec![r#"${c("}")}"#, "m"]),
            (
                r#"a("${tr"\"" + b("}")}", "m")"#,
                vec![r#"${tr"\"" + b("}")}"#, "m"],
            ),
        ] {
            assert_eq!(contents(Family::Blood, line), strings, "{line}");
        }
    }

    #[test]
    fn a_literal_without_escapes_may_stand_in_an_expression() {
        for (line, strings) in [
            (r#"a("${b(r"\")}", "m")"#, vec![r#"${b(r"\")}"#, "m"]),
            (r#"a("${b(r"}")}", "m")"#, vec![r#"${b(r"}")}"#, "m"]),
            (r#"a("${b(r"${")}", "m")"#, vec![r#"${b(r"${")}"#, "m"]),
            (r#"a("${b(b"${")}", "m")"#, vec![r#"${b(b"${")}"#, "m"]),
            (
                r##"a("${b(r#"\"#)}", "m")"##,
                vec![r##"${b(r#"\"#)}"##, "m"],
            ),
            (
                r###"a("${b(r##"}"#\"##)}", "m")"###,
                vec![r###"${b(r##"}"#\"##)}"###, "m"],
            ),
        ] {
            assert_eq!(contents(Family::Blood, line), strings, "{line}");
        }
        // Nothing closes the raw string, so the string is read without expressions.
        let line = r##"a("${b(r#"x"y")}", "m")"##;
        assert_eq!(contents(Family::Blood, line)[0], "${b(r#");
        let text = ["s = \"\"\"", "  ${b(r\"\\\")} \"", "  \"\"\"", "label"];
        let scanned = scan_text(Family::Blood, &text);
        assert_eq!(scanned[1].trim(), "");
        assert_eq!(scanned[3], "label");
    }

    #[test]
    fn a_blood_raw_string_may_span_lines() {
        let text = [
            r#"a(r"one"#,
            r"label // ${",
            r#"two\", "m") // "x"#,
            r#"label "n""#,
        ];
        let scanned = scan_text(Family::Blood, &text);
        assert_eq!(scanned[0].trim_end(), "a(");
        assert_eq!(scanned[1].trim(), "");
        assert_eq!(scanned[2].trim(), r#", "m")"#);
        assert_eq!(
            scanned_strings(Family::Blood, &text),
            [vec![], vec![], vec!["m"], vec!["n"]]
        );
        // Not valid: nothing closes it, so it is code.
        let text = [r#"a(r"one"#, "label"];
        assert_eq!(scan_text(Family::Blood, &text), text);
    }

    #[test]
    fn a_comment_marker_in_a_blood_raw_string_cuts_its_line_only() {
        // As in any string that is kept, what follows the marker is blank.
        let text = [r#"a(r"x//\", "m")"#, r#"label "n""#];
        let scanned = scan_text(Family::Blood, &text);
        assert_eq!(scanned[0].trim_end(), r#"a(r"x"#);
        assert_eq!(scanned[1], text[1]);
        // After the string it is a comment, whatever the string ends with.
        let text = [r#"a(r"C:\") // "label"#, r#"label "n""#];
        let scanned = scan_text(Family::Blood, &text);
        assert_eq!(scanned[0].trim_end(), r#"a(r"C:\")"#);
        assert_eq!(scanned[1], text[1]);
    }

    #[test]
    fn any_blood_string_may_span_lines() {
        for (text, expected) in [
            // The last line ends in a separate `r` or `b`.
            (
                &["u = \"usage", "  -r\"", "log(\"n\")"][..],
                &["u =", "", "log(\"n\")"][..],
            ),
            (
                &["u = \"a", "h(X) b\"", "c(\"n\")"],
                &["u =", "", "c(\"n\")"],
            ),
            // Escapes, dollars and expressions.
            (
                &["u = \"a", "\\\" $${\" + \"n\""],
                &["u =", "        + \"n\""],
            ),
            (&["u = b\"${", "\\\"\" + \"n\""], &["u =", "    + \"n\""]),
            (
                &["u = \"a ${f(\"b", "}\")} c", "d\" + \"n\""],
                &["u =", "", "   + \"n\""],
            ),
            (
                &["u = \"a ${f(r#\"b", "h(\"X\")\"#)} c\" + \"n\""],
                &["u =", "              + \"n\""],
            ),
            (
                &["u = \"\"\"", "a \"q\" ${f(\"}\")}", "\"\"\" + \"n\""],
                &["u =", "", "    + \"n\""],
            ),
            // One line, so they are kept.
            (&["\"$${\" + \"n\" + \"}\""], &["\"$${\" + \"n\" + \"}\""]),
            (&["r#\"\"\"# + \"n\""], &["       + \"n\""]),
            // Not closed, so it is code.
            (&["u = \"a", "b"], &["u = \"a", "b"]),
        ] {
            let scanned = scan_text(Family::Blood, text);
            let scanned: Vec<_> = scanned.iter().map(|line| line.trim_end()).collect();
            assert_eq!(scanned, expected, "{text:?}");
        }
        assert_eq!(
            contents(Family::Blood, "\"$${\" + \"n\" + \"}\""),
            ["$${", "n", "}"]
        );
        // The brackets in an expression are its own.
        let line = r#"f("${g({}, "a")}", "n")"#;
        assert_eq!(contents(Family::Blood, line), [r#"${g({}, "a")}"#, "n"]);
    }

    /// What a [`Literals`] remembers must hold for the place that asks. Neither
    /// text has a literal to blank, as the Lean model says too.
    #[test]
    fn remembered_ends_do_not_change_the_answer() {
        for text in [
            // The search for `"#` fails behind the place that asks for `"`.
            r##""${"${r"""(}#"""#r""##,
            // A `"` and a `"""` are met, and one of them closes.
            r##"*/"${r#" }\"""$r"()"##,
        ] {
            assert_eq!(scan_text(Family::Blood, &[text]), [text]);
        }
    }

    /// Nested and unclosed forms must give an answer, in time.
    #[test]
    fn broken_blood_strings_are_read_in_time() {
        for piece in [
            "\"${r#\"a ",
            "\"${r\"",
            "\"${b\"",
            "r#\"\\",
            "b\"\\\"",
            "${r\"\\\"",
            "\"${",
            "\"\"\"${",
            "\"${'\"'",
            "\"\"\"\"${\\",
            "r##\"r#\"",
            "b\"\"\"#${\"",
        ] {
            let line = piece.repeat(500);
            let start = std::time::Instant::now();
            let scanned = scan_text(Family::Blood, &[&line, &line]);
            for text in [&scanned[0], &line] {
                std::hint::black_box(string_spans(Family::Blood, text));
            }
            assert!(start.elapsed().as_secs() < 5, "{piece:?}");
        }
    }

    #[test]
    fn the_prefixes_mean_nothing_in_other_families() {
        for family in [
            Family::Swift,
            Family::CLike,
            Family::Cpp,
            Family::Csharp,
            Family::Dart,
            Family::Groovy,
            Family::Gleam,
            Family::Hash,
            Family::R,
            Family::Fallback,
        ] {
            for prefix in ["r", "b"] {
                let line = format!(r#"a({prefix}"C:\", "m")"#);
                assert_eq!(contents(family, &line), [r#"C:\", "#, ")"], "{family:?}");
                assert_eq!(scan_text(family, &[&line]), [line], "{family:?}");
            }
        }
        let line = r#"a(b"${", "}", "m")"#;
        assert_eq!(contents(Family::CNested, line), [r#"${", "}"#, "m"]);
    }
}
