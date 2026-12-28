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

pub(super) const fn block(opener: &'static str, closer: &'static str, nested: bool) -> BlockRule {
    BlockRule {
        opener,
        closer,
        nested,
        to_end: false,
    }
}

pub(super) const SLASH: BlockRule = block("/*", "*/", false);
pub(super) const SLASH_NESTED: BlockRule = block("/*", "*/", true);
pub(super) const ML: BlockRule = block("(*", "*)", true);
pub(super) const HTML: BlockRule = block("<!--", "-->", false);
pub(super) const D_NESTED: BlockRule = block("/+", "+/", true);
pub(super) const MDX: BlockRule = block("{/*", "*/}", false);
pub(super) const HASKELL: BlockRule = block("{-", "-}", true);
pub(super) const LISP: BlockRule = block("#|", "|#", true);
pub(super) const POWERSHELL: BlockRule = block("<#", "#>", false);
pub(super) const PHP_TEMPLATE: BlockRule = BlockRule {
    to_end: true,
    ..block("?>", "<?", false)
};

pub(super) const fn hole(opener: &'static str, single: bool) -> Option<Hole> {
    let dollar = false;
    Some(Hole {
        opener,
        single,
        dollar,
    })
}

pub(super) const fn plain(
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
pub(super) fn family_of_name(stem: &str) -> Option<Family> {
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
pub(super) fn family_of_extension(extension: &str) -> Option<Family> {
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
