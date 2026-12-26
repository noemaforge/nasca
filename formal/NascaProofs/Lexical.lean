/-
# Comment and string rules for files without a dedicated lexer

Models `src/core/lexical.rs`, the pure scanner the citation gate uses for
every cited file that is not Rust, JavaScript/TypeScript, Go or Python
(issue #184). Before it existed those files were read as Python, so an
apostrophe in a `//` comment opened a string that never closed (correct
citations were refused) and `/* */`, `%`, `--` and `;` comments were left in
as code (commented-out fields were accepted).

* `familyOf` picks a language family from the file name or the extension and
  `rulesOf` gives its comment and quote rules.
* `scanLine` blanks comments, triple-quoted text and strings that span lines,
  and returns the state carried into the next line.
* A quoted string that closes on its line is kept, up to its real end: the
  strings inside an interpolation (`Rules.hole`) belong to it. One that does
  not close on its line is carried only where the language allows it
  (`Rules.spans`); elsewhere the quote is an ordinary character.
* Anything that can hide later lines opens only if its terminator is ahead in
  the file. A misread opener therefore hides text up to that terminator at
  most, and an opener without one is code. Nested comments count: an inner
  opener nests only while enough closers remain.
* A line-comment marker inside a kept string blanks the rest of the line. That
  over-strips (`"https://x"`), which is the gate's documented fail-closed
  direction. The state is still tracked to the end of the line.
* Ruby `=begin` and Perl POD are whole lines, recognised only at the start of
  a line; so are the bodies of heredocs. Sections may run to the end of the
  file, as the languages allow.

## Abstractions

* A line is a `List Char` without its newline; a text is a list of lines.
* `Rules` holds the markers as character lists. Marker lists are fixed data.
* `ahead` counts terminators by searching the rest of the file. The Rust looks
  them up in an index that it builds once per word.

## Boundary

Not modelled here: reading files, splitting names, choosing the cited lines,
trimming, masking the string literals that remain, and anchor matching.
Quoting that a family's rules do not describe can still be misread: regular
expression literals, Ruby and Perl quote operators, an interpolation that
does not close on its line, and strings that span lines in the families where
`Rules.spans` is empty.
-/

namespace Nasca.Lexical

/-- What a single quote means in a family. -/
inductive QuoteMode
  /-- `'...'` is a string that closes on the same line. -/
  | string
  /-- `'x'` or an escaped character; any other `'` is an ordinary character. -/
  | character
  /-- `'` is always an ordinary character. -/
  | none
  deriving DecidableEq, Repr

/-- A block comment's delimiters and whether it nests. -/
structure BlockRule where
  opener : List Char
  closer : List Char
  nested : Bool
  /-- Whether it may run to the end of the file: PHP's `?>`. -/
  toEnd : Bool := false
  deriving DecidableEq, Repr

/-- Whether `"""` (and `'''` where `'` quotes strings) spans lines, and
whether `\` escapes in it. -/
inductive Triple
  | none | escaped | raw
  deriving DecidableEq, Repr

/-- Text whose closing delimiter depends on the opening one. -/
inductive RawStyle
  | none
  /-- `[==[ ]==]`, a comment after the marker: Lua, CMake. -/
  | long (marker : List Char)
  /-- `{id|...|id}`: OCaml. -/
  | pipe
  /-- `R"id(...)id"`, `r"..."` in R: C++, R. -/
  | paren
  /-- `#"..."#`, `#"""..."""#`: Swift. In Blood a `#"` is an error, and its text is
  no evidence; `Rules.literals` reads `r#"..."#`. -/
  | hash
  /-- Three or more quotes, closed by as many: C#. -/
  | quotes
  deriving DecidableEq, Repr

/-- An expression inside a string, as in `"${x ?: "y"}"`. -/
structure Hole where
  /-- Its last character is the bracket that must balance. -/
  opener : List Char
  /-- Whether single-quoted strings have it too. -/
  single : Bool := false
  /-- Whether only strings written `$"..."` have it, where `{{` is text. -/
  dollar : Bool := false
  deriving DecidableEq, Repr

/-- Comments and text that take whole lines. -/
inductive Sections
  | none
  /-- `=begin` to `=end`, and everything after `__END__`. -/
  | ruby
  /-- POD to `=cut`, and everything after `__END__` or `__DATA__`. -/
  | perl
  deriving DecidableEq, Repr

inductive Heredocs
  | none
  /-- `<<<TAG`. -/
  | php
  /-- `<<TAG`, `<<~TAG`, `<<-TAG`. -/
  | ruby
  /-- `<<TAG`, `<<~TAG`, `<< "TAG"`. -/
  | perl
  deriving DecidableEq, Repr

structure Rules where
  lineMarkers : List (List Char)
  blocks : List BlockRule
  single : QuoteMode
  triple : Triple := .none
  /-- Quotes whose strings may span lines, and whether `\` escapes in them. -/
  spans : List (Char × Bool) := []
  /-- Texts that look like a comment opener and are code. -/
  exceptions : List (List Char) := []
  /-- Markers of string text that runs to the end of the line. -/
  lineStrings : List (List Char) := []
  raw : RawStyle := .none
  hole : Option Hole := none
  /-- `@"..."` strings, which span lines and have no backslash escapes. -/
  verbatim : Bool := false
  /-- Blood's string literals, which may span lines and stand inside each other.
  `bloodLiteral` reads them. -/
  literals : Bool := false
  /-- Whether `\` may be an ordinary character before a closing `'`: SQL. -/
  rawClose : Bool := false
  /-- V's character literals in backquotes. -/
  rune : Bool := false
  /-- Prefix of a character literal without quotes: `$"`, `?"`, `\"`. -/
  charPrefix : Option Char := none
  /-- Elixir `~r/.../`, which may span lines. -/
  sigils : Bool := false
  /-- Whether strings and `exceptions` are skipped inside a block comment:
  OCaml, F#. -/
  tokensInBlocks : Bool := false
  /-- Whether a block comment opens only at the start of a line or after a
  blank, so that `dist/*` opens none. -/
  looseBlocks : Bool := false
  sections : Sections := .none
  heredocs : Heredocs := .none
  /-- Text outside the program: PHP's `?> ... <?`. A file that contains the
  closer starts in it. -/
  template : Option BlockRule := none
  deriving DecidableEq, Repr

/-- Language families that share comment and quote rules. -/
inductive Family
  | cLike | cpp | csharp | dlang | vlang | cNested | swift | cQuoted | groovy | dart | zig
  | gleam | blood | php | hash | toml | powershell | cmake | elixir | r | perl | markdown | ruby
  | erlang | haskell | lua | sql | lisp | elisp | ocaml | fsharp | markup | fallback
  deriving DecidableEq, Repr

def slashBlock (nested : Bool) : BlockRule := ⟨['/', '*'], ['*', '/'], nested, false⟩
def mlBlock : BlockRule := ⟨['(', '*'], ['*', ')'], true, false⟩
def htmlBlock : BlockRule := ⟨['<', '!', '-', '-'], ['-', '-', '>'], false, false⟩
def phpTemplate : BlockRule := ⟨['?', '>'], ['<', '?'], false, true⟩
def dollarHole (single : Bool) : Hole := { opener := ['$', '{'], single }

def rulesOf : Family → Rules
  | .cLike =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock false], single := .character,
      triple := .escaped }
  | .cpp =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock false], single := .character,
      raw := .paren }
  | .csharp =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock false], single := .character,
      raw := .quotes, hole := some { opener := ['{'], dollar := true }, verbatim := true }
  | .dlang =>
    { lineMarkers := [['/', '/']],
      blocks := [slashBlock false, ⟨['/', '+'], ['+', '/'], true, false⟩], single := .character,
      spans := [('"', true), ('`', false)] }
  | .vlang =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock true], single := .string,
      spans := [('"', true), ('\'', true)], hole := some (dollarHole true), rune := true }
  | .cNested =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock true], single := .character,
      triple := .raw, hole := some (dollarHole false) }
  | .swift =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock true], single := .none,
      triple := .escaped, raw := .hash, hole := some { opener := ['\\', '('] } }
  | .cQuoted =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock false], single := .string }
  | .groovy =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock false], single := .string,
      triple := .escaped, hole := some (dollarHole false) }
  | .dart =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock true], single := .string,
      triple := .escaped, hole := some (dollarHole true) }
  | .zig =>
    { lineMarkers := [['/', '/']], blocks := [], single := .character,
      lineStrings := [['\\', '\\']] }
  | .gleam =>
    { lineMarkers := [['/', '/']], blocks := [], single := .character,
      spans := [('"', true)] }
  | .blood =>
    { lineMarkers := [['/', '/']], blocks := [], single := .character, raw := .hash,
      literals := true }
  | .php =>
    { lineMarkers := [['/', '/'], ['#']], blocks := [slashBlock false, phpTemplate],
      single := .string, spans := [('"', true), ('\'', true)], exceptions := [['#', '[']],
      hole := some { opener := ['{', '$'] }, heredocs := .php, template := some phpTemplate }
  | .hash =>
    { lineMarkers := [['#']], blocks := [], single := .string }
  | .toml =>
    { lineMarkers := [['#']], blocks := [], single := .string, triple := .escaped }
  | .powershell =>
    { lineMarkers := [['#']], blocks := [⟨['<', '#'], ['#', '>'], false, false⟩],
      single := .string }
  | .cmake =>
    { lineMarkers := [['#']], blocks := [], single := .none, raw := .long ['#'] }
  | .elixir =>
    { lineMarkers := [['#']], blocks := [], single := .string, triple := .escaped,
      spans := [('"', true), ('\'', true)], hole := some { opener := ['#', '{'], single := true },
      charPrefix := some '?', sigils := true }
  | .r =>
    { lineMarkers := [['#']], blocks := [], single := .string,
      spans := [('"', true), ('\'', true)], raw := .paren }
  | .perl =>
    { lineMarkers := [['#']], blocks := [], single := .string, sections := .perl,
      heredocs := .perl }
  | .markdown =>
    { lineMarkers := [['#']],
      blocks := [htmlBlock, ⟨['{', '/', '*'], ['*', '/', '}'], false, false⟩],
      single := .string }
  | .ruby =>
    { lineMarkers := [['#']], blocks := [], single := .string,
      hole := some { opener := ['#', '{'] }, sections := .ruby, heredocs := .ruby }
  | .erlang =>
    { lineMarkers := [['%']], blocks := [], single := .string, triple := .raw,
      spans := [('"', true)], charPrefix := some '$' }
  | .haskell =>
    { lineMarkers := [['-', '-']], blocks := [⟨['{', '-'], ['-', '}'], true, false⟩],
      single := .character, triple := .escaped }
  | .lua =>
    { lineMarkers := [['-', '-']], blocks := [], single := .string, raw := .long ['-', '-'] }
  | .sql =>
    { lineMarkers := [['-', '-'], ['#', ' ']], blocks := [slashBlock true],
      single := .string, spans := [('\'', true), ('"', true)], rawClose := true }
  | .lisp =>
    { lineMarkers := [[';'], ['#', '_']], blocks := [⟨['#', '|'], ['|', '#'], true, false⟩],
      single := .none, spans := [('"', true)], charPrefix := some '\\' }
  | .elisp =>
    { lineMarkers := [[';']], blocks := [], single := .none, spans := [('"', true)],
      charPrefix := some '?' }
  | .ocaml =>
    { lineMarkers := [], blocks := [mlBlock], single := .character, spans := [('"', true)],
      raw := .pipe, tokensInBlocks := true }
  | .fsharp =>
    { lineMarkers := [['/', '/']], blocks := [mlBlock], single := .character,
      triple := .raw, spans := [('"', true)], exceptions := [['(', '*', ')']], verbatim := true,
      tokensInBlocks := true }
  | .markup =>
    { lineMarkers := [], blocks := [htmlBlock], single := .none }
  | .fallback =>
    { lineMarkers := [['/', '/'], ['#']], blocks := [slashBlock false, htmlBlock],
      single := .string, triple := .escaped, looseBlocks := true }

/-- Extensions (lower-case) of each family. -/
def familyExtensions : List (Family × List String) := [
  (.cLike, ["java"]),
  (.cpp, ["c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx"]),
  (.csharp, ["cs"]),
  (.dlang, ["d"]),
  (.vlang, ["v"]),
  (.cNested, ["kt", "kts", "scala", "sc"]),
  (.swift, ["swift", "swiftinterface"]),
  (.cQuoted, ["proto", "css", "scss", "less", "json", "jsonc", "json5"]),
  (.groovy, ["groovy", "gradle"]),
  (.dart, ["dart"]),
  (.zig, ["zig"]),
  (.gleam, ["gleam"]),
  (.blood, ["blood"]),
  (.php, ["php"]),
  (.hash, ["sh", "bash", "zsh", "ksh", "fish", "awk", "yaml", "yml", "rst", "txt", "mk",
    "mak", "make", "dockerfile", "containerfile", "env", "conf", "cfg", "properties", "just"]),
  (.toml, ["toml", "graphql", "gql", "bzl", "bazel", "star"]),
  (.powershell, ["ps1", "psm1", "psd1"]),
  (.cmake, ["cmake"]),
  (.elixir, ["ex", "exs"]),
  (.r, ["r"]),
  (.perl, ["pl", "pm"]),
  (.markdown, ["md", "markdown", "mdx"]),
  (.ruby, ["rb", "rake", "gemspec", "ru", "cr"]),
  (.erlang, ["erl", "hrl"]),
  (.haskell, ["hs", "elm", "purs"]),
  (.lua, ["lua"]),
  (.sql, ["sql"]),
  (.lisp, ["clj", "cljs", "cljc", "edn", "lisp", "scm", "rkt"]),
  (.elisp, ["el"]),
  (.ocaml, ["ml", "mli"]),
  (.fsharp, ["fs", "fsi", "fsx"]),
  (.markup, ["html", "htm", "xml", "svg"])
]

/-- Files known by name: the lower-case name up to its first dot, not counting
a leading one, so that `Dockerfile.dev` and `.env.local` are included. -/
def familyNames : List (Family × List String) := [
  (.hash, ["makefile", "gnumakefile", "dockerfile", "containerfile", "justfile", "caddyfile",
    "procfile", "codeowners", ".env", ".envrc", ".gitignore", ".dockerignore"]),
  (.cmake, ["cmakelists"]),
  (.ruby, ["rakefile", "gemfile", "podfile", "vagrantfile", "fastfile", "brewfile"]),
  (.groovy, ["jenkinsfile"])
]

def lookupFamily (table : List (Family × List String)) (key : Option String) : Option Family :=
  key.bind fun key => (table.find? (·.2.contains key)).map (·.1)

/-- The family of a file: by name, then by extension, else `fallback`. -/
def familyOf (stem extension : Option String) : Family :=
  match lookupFamily familyNames stem with
  | some family => family
  | none => (lookupFamily familyExtensions extension).getD .fallback

/-- A heredoc's end marker, and whether blanks may precede it. -/
structure Tag where
  name : List Char
  indented : Bool
  deriving DecidableEq, Repr

/-- Scanner state. `skip` counts characters still to consume. -/
inductive St
  | code
  /-- In a string that closes on this line, `left` characters from here. -/
  | str (left : Nat)
  | line
  /-- In a block comment, inside `depth` enclosing ones. -/
  | block (rule : BlockRule) (depth skip : Nat)
  /-- The tail of a closing delimiter. -/
  | closing (skip : Nat)
  /-- In a literal of Blood that ends `left` characters from here, the ends of
  lines included. -/
  | long (left : Nat)
  | triple (quote : Char) (skip : Nat)
  /-- In a string that spans lines. -/
  | text (quote : Char) (escapes : Bool) (skip : Nat)
  | section
  | ended
  /-- In the bodies of the heredocs with these tags. -/
  | heredoc (tags : List Tag)
  deriving DecidableEq, Repr

def isBlank (c : Char) : Bool := c == ' ' || c == '\t' || c == '\r'
def isName (c : Char) : Bool := c.isAlphanum || c == '_'

/-! ### Terminators -/

def occurrences (word : List Char) : List Char → Nat
  | [] => 0
  | c :: rest => (if word.isPrefixOf (c :: rest) then 1 else 0) + occurrences word rest

/-- How often `word` occurs in the rest of the line and in the lines after
it. Text that may span lines opens only when its terminator is ahead. -/
def ahead (word rest : List Char) (later : List (List Char)) : Nat :=
  occurrences word rest + (later.map (occurrences word)).sum

/-! ### Strings that close on their line -/

/-- Characters up to and including the `quote` that closes a string on this
line, honouring backslash escapes. -/
def stringClose (quote : Char) : List Char → Option Nat
  | [] => none
  | [c] => if c = quote then some 1 else none
  | c :: d :: rest =>
    if c = '\\' then (stringClose quote rest).map (· + 2)
    else if c = quote then some 1
    else (stringClose quote (d :: rest)).map (· + 1)

/-- The same without escapes. -/
def plainClose (quote : Char) : List Char → Option Nat
  | [] => none
  | c :: rest => if c = quote then some 1 else (plainClose quote rest).map (· + 1)

/-- The same for a verbatim string, where a doubled quote is a quote. -/
def verbatimClose : List Char → Option Nat
  | [] => none
  | [c] => if c = '"' then some 1 else none
  | c :: d :: rest =>
    if c = '"' then
      if d = '"' then (verbatimClose rest).map (· + 2) else some 1
    else (verbatimClose (d :: rest)).map (· + 1)

/-- The same for SQL, where some dialects escape with `\` and others do not. A
quote after a `\` closes the string when the quotes left on the line pair up,
as after `'\'` in `ESCAPE '\' AND x = 'y'`, but not in `'it\'s'`. -/
def sqlClose (text : List Char) : Option Nat :=
  (plainClose '\'' text).map fun plain =>
    if (text.drop plain).count '\'' % 2 = 0 then plain
    else (stringClose '\'' text).getD plain

/-- Characters up to and including the first `quote` within `fuel` characters. -/
def quoteWithin (quote : Char) : Nat → List Char → Option Nat
  | 0, _ => none
  | _, [] => none
  | fuel + 1, c :: rest =>
    if c = quote then some 1 else (quoteWithin quote fuel rest).map (· + 1)

/-- Closing distance of a character literal: one character, or an escape of
at most ten characters after the backslash and its first character. -/
def charClose (quote : Char) : List Char → Option Nat
  | '\\' :: _ :: rest => (quoteWithin quote 10 rest).map (· + 2)
  | c :: d :: _ => if c ≠ quote ∧ d = quote then some 2 else none
  | _ => none

/-- Characters after the prefix `c` that belong to a character literal. Only
those that could be misread matter. -/
def charLiteral (rules : Rules) (c : Char) (rest : List Char) : Option Nat :=
  if rules.charPrefix = some c then
    match rest with
    | '\\' :: _ :: _ => some (if c = '\\' then 1 else 2)
    | '"' :: _ => some 1
    | '\'' :: _ => some 1
    | _ => none
  else none

/-- What an interpolated string is inside of, innermost first. -/
inductive Frame
  /-- A string, and whether it has holes. -/
  | str (quote : Char) (holes : Bool)
  /-- A hole, inside `depth` brackets of its own. -/
  | hole (depth : Nat)
  deriving DecidableEq, Repr

def closingBracket (hole : Hole) : Char :=
  if hole.opener.getLast? = some '(' then ')' else '}'

/-- The frames after the character `c`, and how many characters to skip. -/
def frameStep (rules : Rules) (hole : Hole) (c : Char) (rest : List Char) :
    List Frame → List Frame × Nat
  | [] => ([], 0)
  | .str quote holes :: outer =>
    if holes && hole.dollar && ['{', '{'].isPrefixOf (c :: rest) then (.str quote holes :: outer, 1)
    else if holes && hole.opener.isPrefixOf (c :: rest) then
      (.hole 0 :: .str quote holes :: outer, hole.opener.length - 1)
    else if c = '\\' then (.str quote holes :: outer, 1)
    else if c = quote then (outer, 0)
    else (.str quote holes :: outer, 0)
  | .hole depth :: outer =>
    match charLiteral rules c rest with
    | some left => (.hole depth :: outer, left)
    | none =>
      if hole.dollar && ['$', '"'].isPrefixOf (c :: rest) then
        (.str '"' true :: .hole depth :: outer, 1)
      else if c = '"' then (.str '"' (!hole.dollar) :: .hole depth :: outer, 0)
      else if c = '\'' then
        match rules.single with
        | .string => (.str '\'' hole.single :: .hole depth :: outer, 0)
        | .character => (.hole depth :: outer, (charClose '\'' rest).getD 0)
        | .none => (.hole depth :: outer, 0)
      else if c = closingBracket hole then
        match depth with
        | 0 => (outer, 0)
        | depth + 1 => (.hole depth :: outer, 0)
      else if hole.opener.getLast? = some c then (.hole (depth + 1) :: outer, 0)
      else (.hole depth :: outer, 0)

/-- Characters after which every frame has closed, on this line. -/
def framesClose (rules : Rules) (hole : Hole) : List Frame → Nat → List Char → Option Nat
  | [], 0, _ => some 0
  | _, _, [] => none
  | frames, skip + 1, _ :: rest => (framesClose rules hole frames skip rest).map (· + 1)
  | frames, 0, c :: rest =>
    let next := frameStep rules hole c rest frames
    (framesClose rules hole next.1 next.2 rest).map (· + 1)

/-- The hole that strings closed by `quote` have. -/
def holeOf (rules : Rules) (quote : Char) : Option Hole :=
  rules.hole.filter fun hole => !hole.dollar && (quote != '\'' || hole.single)

/-- Closing distance of an ordinary string. When its holes do not close on
the line it is read without them. -/
def quotedClose (rules : Rules) (hole : Option Hole) (quote : Char) (text : List Char) :
    Option Nat :=
  match hole.bind fun hole => framesClose rules hole [.str quote true] 0 text with
  | some left => some left
  | none => stringClose quote text

/-- Length of the hole at the start of `text`, when it closes on this line. -/
def holeLength (rules : Rules) (quote : Char) (text : List Char) : Option Nat :=
  (holeOf rules quote).bind fun hole =>
    if hole.opener.isPrefixOf text then
      (framesClose rules hole [.hole 0] 0 (text.drop hole.opener.length)).map
        (· + hole.opener.length)
    else none

/-- Distance to the closing quote when `c` opens a string on this line. -/
def opensString (rules : Rules) (c : Char) (rest : List Char) : Option Nat :=
  if c = '"' then quotedClose rules (holeOf rules '"') '"' rest
  else if c = '\'' then
    match rules.single with
    | .string =>
      if rules.rawClose then sqlClose rest else quotedClose rules (holeOf rules '\'') '\'' rest
    | .character => charClose '\'' rest
    | .none => none
  else if c = '`' && rules.rune then charClose '`' rest
  else if c = '$' then
    match rest with
    | '"' :: body =>
      if ['"', '"'].isPrefixOf body then none
      else (rules.hole.filter (·.dollar)).bind fun hole =>
        (quotedClose rules (some hole) '"' body).map (· + 1)
    | _ => none
  else none

/-! ### Blood's string literals

* `"..."` and `"""` have escapes, `$$` for a dollar, and expressions `${...}` that
  may hold any other literal.
* `r"..."` and `r#"..."#` have none of them; `b"..."` has escapes only.

All of them may span lines, so they are read from the rest of the file. -/

/-- Characters before the first `word`. -/
def lengthBefore (word : List Char) : List Char → Option Nat
  | [] => none
  | c :: rest =>
    if word.isPrefixOf (c :: rest) then some 0 else (lengthBefore word rest).map (· + 1)

/-- Whether `prev` ends a name, so that a letter after it is not a prefix:
`tr"..."` calls `tr.begin` with an ordinary string. -/
def endsName (prev : Option Char) : Bool := prev.any isName

/-- Characters after `c` of the `r"..."`, `r#"..."#` or `b"..."` that starts with
it, and whether it has a `#`. -/
def prefixedClose (prev : Option Char) (c : Char) (rest : List Char) : Option (Nat × Bool) :=
  if endsName prev then none
  else if c = 'r' then
    let hashes := rest.takeWhile (· == '#')
    match rest.drop hashes.length with
    | '"' :: body => (lengthBefore ('"' :: hashes) body).map
        fun len => (len + 2 * (hashes.length + 1), !hashes.isEmpty)
    | _ => none
  else if c = 'b' then
    match rest with
    | '"' :: body => (stringClose '"' body).map (· + 1, false)
    | _ => none
  else none

/-- What a literal of Blood is inside of, innermost first. -/
inductive Piece
  | str
  /-- `"""`, which closes at the last three quotes of a run. -/
  | triple
  /-- `${...}`, inside `depth` brackets of its own. -/
  | hole (depth : Nat)
  deriving DecidableEq, Repr

/-- A character of a string that does not close it: how many to skip after it, and
whether an expression opens. -/
def textStep (c : Char) (rest : List Char) (pieces : List Piece) : List Piece × Nat :=
  if c = '\\' then (pieces, 1)
  else if c = '$' && rest.head? = some '$' then (pieces, 1)
  else if c = '$' && rest.head? = some '{' then (.hole 0 :: pieces, 1)
  else (pieces, 0)

/-- The pieces after the character `c`, and how many characters to skip. -/
def pieceStep (prev : Option Char) (c : Char) (rest : List Char) :
    List Piece → List Piece × Nat
  | [] => ([], 0)
  | .str :: outer => if c = '"' then (outer, 0) else textStep c rest (.str :: outer)
  | .triple :: outer =>
    if c = '"' && ['"', '"'].isPrefixOf rest && rest[2]? != some '"' then (outer, 2)
    else textStep c rest (.triple :: outer)
  | .hole depth :: outer =>
    match prefixedClose prev c rest with
    | some (left, _) => (.hole depth :: outer, left)
    | none =>
      if c = '"' then
        if ['"', '"'].isPrefixOf rest then (.triple :: .hole depth :: outer, 2)
        else (.str :: .hole depth :: outer, 0)
      else if c = '\'' then (.hole depth :: outer, (charClose '\'' rest).getD 0)
      else if c = '{' then (.hole (depth + 1) :: outer, 0)
      else if c = '}' then
        match depth with
        | 0 => (outer, 0)
        | depth + 1 => (.hole depth :: outer, 0)
      else (.hole depth :: outer, 0)

/-- Characters after which every piece has closed. -/
def piecesClose : Option Char → List Piece → Nat → List Char → Option Nat
  | _, [], 0, _ => some 0
  | _, _, _, [] => none
  | _, pieces, skip + 1, c :: rest => (piecesClose (some c) pieces skip rest).map (· + 1)
  | prev, pieces, 0, c :: rest =>
    let next := pieceStep prev c rest pieces
    (piecesClose (some c) next.1 next.2 rest).map (· + 1)

/-- Characters after `c` of the literal that starts with it, and whether its text
is blank even when it ends on its line. -/
def bloodLiteral (prev : Option Char) (c : Char) (rest : List Char) : Option (Nat × Bool) :=
  if c = '"' then
    match if ['"', '"'].isPrefixOf rest then piecesClose none [.triple] 2 rest else none with
    | some left => some (left, true)
    | none => (piecesClose none [.str] 0 rest).map (·, false)
  else prefixedClose prev c rest

/-- The rest of a file: of the line, and the lines after it. -/
def joined (rest : List Char) (later : List (List Char)) : List Char :=
  rest ++ later.flatMap ('\n' :: ·)

/-- Characters after `c` of the literal of Blood that starts with it, and whether
it is kept: a `"..."`, `r"..."` or `b"..."` that ends on this line. -/
def opensBlood (rules : Rules) (later : List (List Char)) (prev : Option Char) (c : Char)
    (rest : List Char) : Option (Nat × Bool) :=
  if rules.literals then
    (bloodLiteral prev c (joined rest later)).map
      fun found => (found.1, !found.2 && decide (found.1 ≤ rest.length))
  else none

/-- The first of the literals that close on this line. -/
def opensLiteral (rules : Rules) (c : Char) (rest : List Char) : Option Nat :=
  match charLiteral rules c rest with
  | some left => some left
  | none => opensString rules c rest

/-! ### Comments and text that may span lines -/

/-- Length of the exception at the start of `text`. -/
def exceptionLength (rules : Rules) (text : List Char) : Option Nat :=
  (rules.exceptions.find? (·.isPrefixOf text)).map (·.length)

def hasMarker (rules : Rules) (text : List Char) : Bool :=
  (exceptionLength rules text).isNone && rules.lineMarkers.any (·.isPrefixOf text)

/-- Number of `=` before the second `[` of a long bracket. -/
def bracketLevel : List Char → Option Nat
  | '[' :: _ => some 0
  | '=' :: rest => (bracketLevel rest).map (· + 1)
  | _ => none

/-- The rule of a long bracket at the start of `text`, after `before`
characters of its comment marker. -/
def longBracket (before : Nat) : List Char → Option (BlockRule × Nat)
  | '[' :: rest => (bracketLevel rest).map fun level =>
      (⟨[], ']' :: List.replicate level '=' ++ [']'], false, false⟩, before + level + 2)
  | _ => none

/-- The closing delimiter of a raw text that opens at the start of `text`, as
a rule, and the length of its opener. -/
def opensRaw : RawStyle → List Char → Option (BlockRule × Nat)
  | .none, _ => none
  | .long marker, text =>
    if marker.isPrefixOf text then longBracket marker.length (text.drop marker.length)
    else longBracket 0 text
  | .pipe, '{' :: rest =>
    let id := rest.takeWhile fun c => c.isLower || c == '_'
    if (rest.drop id.length).head? = some '|' then
      some (⟨[], '|' :: id ++ ['}'], false, false⟩, id.length + 2)
    else none
  | .paren, c :: '"' :: rest =>
    let id := rest.takeWhile fun c => isName c || c == '-'
    if (c == 'R' || c == 'r') && (rest.drop id.length).head? = some '(' then
      some (⟨[], ')' :: id ++ ['"'], false, false⟩, id.length + 3)
    else none
  | .hash, text =>
    let hashes := text.takeWhile (· == '#')
    let quotes := if ['"', '"', '"'].isPrefixOf (text.drop hashes.length) then ['"', '"', '"']
      else ['"']
    if !hashes.isEmpty && quotes.isPrefixOf (text.drop hashes.length) then
      some (⟨[], quotes ++ hashes, false, false⟩, hashes.length + quotes.length)
    else none
  | .quotes, text =>
    let quotes := text.takeWhile (· == '"')
    if 3 ≤ quotes.length then some (⟨[], quotes, false, false⟩, quotes.length) else none
  | _, _ => none

/-- Whether a comment or raw text whose opener has `len` characters ends. -/
def terminated (later : List (List Char)) (text : List Char) (rule : BlockRule) (len : Nat) :
    Bool :=
  rule.toEnd || decide (0 < ahead rule.closer (text.drop len) later)

/-- The block comment or raw text that opens here, and the length of its
opener. -/
def opensBlock (rules : Rules) (later : List (List Char)) (prev : Option Char)
    (text : List Char) : Option (BlockRule × Nat) :=
  match (opensRaw rules.raw text).filter fun found => terminated later text found.1 found.2 with
  | some found => some found
  | none =>
    if (exceptionLength rules text).isSome || (rules.looseBlocks && prev.any (!isBlank ·)) then none
    else (rules.blocks.find? fun rule =>
        rule.opener.isPrefixOf text && terminated later text rule rule.opener.length).map
      fun rule => (rule, rule.opener.length)

def opensTriple (rules : Rules) (later : List (List Char)) (text : List Char) : Bool :=
  match text with
  | c :: rest =>
    rules.triple != .none && (c == '"' || (c == '\'' && rules.single == .string)) &&
      [c, c].isPrefixOf rest && decide (0 < ahead [c, c, c] (rest.drop 2) later)
  | [] => false

/-- The prefix length and body of a verbatim string. -/
def verbatimBody (rules : Rules) (text : List Char) : Option (Nat × List Char) :=
  if rules.verbatim then
    match text with
    | '@' :: '"' :: rest => some (2, rest)
    | '@' :: '$' :: '"' :: rest => some (3, rest)
    | _ => none
  else none

def sigilCloser : Char → Option Char
  | '/' => some '/' | '|' => some '|' | '(' => some ')'
  | '[' => some ']' | '{' => some '}' | '<' => some '>'
  | _ => none

/-- The closer of a sigil, and the length of its name and opening delimiter,
after its `~`. -/
def opensSigil (rules : Rules) (c : Char) (rest : List Char) : Option (Char × Nat) :=
  let name := rest.takeWhile Char.isAlpha
  if rules.sigils && c == '~' && !name.isEmpty then
    ((rest.drop name.length).head?.bind sigilCloser).map (·, name.length + 1)
  else none

/-- A string that may go on after this line: its closing quote, whether `\`
escapes in it, and the characters of its opener after the first. -/
def opensText (rules : Rules) (later : List (List Char)) (c : Char) (rest : List Char) :
    Option (Char × Bool × Nat) :=
  let found := match opensSigil rules c rest with
    | some (closer, len) => some (closer, true, len)
    | none => (rules.spans.lookup c).map fun escapes => (c, escapes, 0)
  found.filter fun found => decide (0 < ahead [found.1] (rest.drop found.2.2) later)

/-- Tail of a delimiter of which `skip` characters remain. -/
def tail : Nat → St
  | 0 => .code
  | skip + 1 => .closing (skip + 1)

/-- State after a string character when `left` characters remain. -/
def strNext : Nat → St
  | 0 => .code
  | left + 1 => .str (left + 1)

/-- The same for a literal of Blood that is blank. -/
def longNext : Nat → St
  | 0 => .code
  | left + 1 => .long (left + 1)

/-- A verbatim string: kept when it closes on this line. -/
def verbatimNext (later : List (List Char)) (c : Char) (len : Nat) (body : List Char) : St × Char :=
  match verbatimClose body with
  | some left => (strNext (len - 1 + left), c)
  | none => if 0 < ahead ['"'] body later then (.text '"' false (len - 1), ' ') else (.code, c)

/-- A character of code: the next state and the character emitted. -/
def stepCode (rules : Rules) (later : List (List Char)) (prev : Option Char) (c : Char)
    (rest : List Char) : St × Char :=
  match opensBlock rules later prev (c :: rest) with
  | some (rule, len) => (.block rule 0 (len - 1), ' ')
  | none =>
    if hasMarker rules (c :: rest) || rules.lineStrings.any (·.isPrefixOf (c :: rest)) then
      (.line, ' ')
    else match verbatimBody rules (c :: rest) with
      | some (len, body) => verbatimNext later c len body
      | none =>
        match opensBlood rules later prev c rest with
        | some (left, true) => (strNext left, c)
        | some (left, false) => (longNext left, ' ')
        | none =>
          if opensTriple rules later (c :: rest) then (.triple c 2, ' ')
          else match opensLiteral rules c rest with
            | some left => (strNext left, c)
            | none =>
              match opensText rules later c rest with
              | some (quote, escapes, skip) => (.text quote escapes skip, ' ')
              | none => (.code, c)

/-- Characters to skip after `c` in a block comment that holds tokens. -/
def blockToken (rules : Rules) (c : Char) (rest : List Char) : Option Nat :=
  if rules.tokensInBlocks then
    match exceptionLength rules (c :: rest) with
    | some len => some (len - 1)
    | none =>
      if c = '"' then stringClose '"' rest
      else if c = '\'' then charClose '\'' rest
      else none
  else none

/-- A character of a block comment. An opener inside it nests only while
enough closers are left to close every level. -/
def stepBlock (rules : Rules) (later : List (List Char)) (rule : BlockRule) (depth : Nat)
    (c : Char) (rest : List Char) : St :=
  match blockToken rules c rest with
  | some skip => .block rule depth skip
  | none =>
    if rule.closer.isPrefixOf (c :: rest) then
      match depth with
      | 0 => tail (rule.closer.length - 1)
      | depth + 1 => .block rule depth (rule.closer.length - 1)
    else if rule.nested && rule.opener.isPrefixOf (c :: rest) &&
        decide (depth + 1 < ahead rule.closer ((c :: rest).drop rule.opener.length) later) then
      .block rule (depth + 1) (rule.opener.length - 1)
    else .block rule depth 0

/-- A character of triple-quoted text. The last three quotes of a run close it. -/
def stepTriple (rules : Rules) (quote c : Char) (rest : List Char) : St :=
  match holeLength rules quote (c :: rest) with
  | some len => .triple quote (len - 1)
  | none =>
    if rules.triple == .escaped && c == '\\' then .triple quote 1
    else if [quote, quote, quote].isPrefixOf (c :: rest) && rest[2]? != some quote then tail 2
    else .triple quote 0

/-- A character of a string that spans lines. A doubled quote is text: that is
how SQL and verbatim strings write one, and elsewhere it is not valid code. -/
def stepText (rules : Rules) (quote : Char) (escapes : Bool) (c : Char) (rest : List Char) : St :=
  match holeLength rules quote (c :: rest) with
  | some len => .text quote escapes (len - 1)
  | none =>
    if escapes && c == '\\' then .text quote escapes 1
    else if c = quote then
      if (quote == '"' || quote == '\'') && [quote].isPrefixOf rest then .text quote escapes 1
      else .code
    else .text quote escapes 0

/-- One character: the next state and the character emitted (blank for
comments, triple-quoted text and strings that span lines). `prev` is the
character before it and `later` the lines after its line. -/
def step (rules : Rules) (later : List (List Char)) (prev : Option Char) (st : St) (c : Char)
    (rest : List Char) : St × Char :=
  match st with
  | .code => stepCode rules later prev c rest
  | .str left => (strNext (left - 1), c)
  | .line => (.line, ' ')
  | .closing skip => (tail (skip - 1), ' ')
  | .long left => (longNext (left - 1), ' ')
  | .block rule depth (skip + 1) => (.block rule depth skip, ' ')
  | .block rule depth 0 => (stepBlock rules later rule depth c rest, ' ')
  | .triple quote (skip + 1) => (.triple quote skip, ' ')
  | .triple quote 0 => (stepTriple rules quote c rest, ' ')
  | .text quote escapes (skip + 1) => (.text quote escapes skip, ' ')
  | .text quote escapes 0 => (stepText rules quote escapes c rest, ' ')
  | .section => (.section, ' ')
  | .ended => (.ended, ' ')
  | .heredoc tags => (.heredoc tags, ' ')

/-- Whether a line-comment marker inside a kept string blanks what follows. -/
def cuts (rules : Rules) (st : St) (text : List Char) : Bool :=
  match st with
  | .str _ => hasMarker rules text
  | _ => false

/-! ### Whole lines -/

/-- `word` starts the line and is not followed by a character that satisfies
`more`. -/
def startsLine (word : List Char) (more : Char → Bool) (line : List Char) : Bool :=
  word.isPrefixOf line && !((line.drop word.length).head?.any more)

def opensSection : Sections → List Char → Bool
  | .none, _ => false
  | .ruby, line => startsLine ['=', 'b', 'e', 'g', 'i', 'n'] (!isBlank ·) line
  | .perl, line => match line with
    | '=' :: c :: _ => c.isAlpha
    | _ => false

def closesSection : Sections → List Char → Bool
  | .none, _ => true
  | .ruby, line => startsLine ['=', 'e', 'n', 'd'] (!isBlank ·) line
  | .perl, line => startsLine ['=', 'c', 'u', 't'] (·.isAlpha) line

/-- The rest of the file is data. -/
def endsCode : Sections → List Char → Bool
  | .none, _ => false
  | .ruby, line => startsLine ['_', '_', 'E', 'N', 'D', '_', '_'] (!isBlank ·) line
  | .perl, line => startsLine ['_', '_', 'E', 'N', 'D', '_', '_'] isName line ||
      startsLine ['_', '_', 'D', 'A', 'T', 'A', '_', '_'] isName line

/-- The name at the start of `text`. -/
def bareTag (text : List Char) : Option (List Char) :=
  let name := text.takeWhile isName
  if name.head?.any (!·.isDigit) then some name else none

def isQuote (c : Char) : Bool := c == '"' || c == '\'' || c == '`'

/-- A heredoc tag: a name, or any text in quotes. -/
def tagName : List Char → Option (List Char)
  | [] => none
  | c :: rest =>
    if isQuote c then
      let name := rest.takeWhile (· != c)
      if (rest.drop name.length).isEmpty || name.getLast?.all isBlank then none else some name
    else bareTag (c :: rest)

/-- The tag of a heredoc that starts at `text`. -/
def heredocTag : Heredocs → List Char → Option Tag
  | .php, '<' :: '<' :: '<' :: rest =>
    let rest := rest.dropWhile isBlank
    (bareTag (if rest.head?.any isQuote then rest.tail else rest)).map (⟨·, true⟩)
  | .ruby, '<' :: '<' :: rest =>
    if rest.head? = some '~' ∨ rest.head? = some '-' then (tagName rest.tail).map (⟨·, true⟩)
    else (tagName rest).map (⟨·, false⟩)
  | .perl, '<' :: '<' :: rest =>
    let indented := rest.head? = some '~'
    let rest := if indented then rest.tail else rest
    let quoted := rest.dropWhile isBlank
    (tagName (if quoted.head?.any isQuote then quoted else rest)).map (⟨·, indented⟩)
  | _, _ => none

def closesHeredoc (heredocs : Heredocs) (tag : Tag) (line : List Char) : Bool :=
  let line := if tag.indented then line.dropWhile isBlank else line
  match heredocs with
  | .php => startsLine tag.name isName line
  | _ => tag.name.isPrefixOf line && (line.drop tag.name.length).all isBlank

/-- The state that awaits the heredocs with these tags. A tag that no later
line closes opens none: `1 <<BITS` is a shift. -/
def awaits (heredocs : Heredocs) (later : List (List Char)) : List Tag → St
  | [] => .code
  | tag :: more =>
    if later.any (closesHeredoc heredocs tag) then .heredoc (tag :: more)
    else awaits heredocs later more

/-- Tags of the heredocs a line opens. -/
def tagsFrom (rules : Rules) (later : List (List Char)) : Option Char → St → List Char → List Tag
  | _, _, [] => []
  | prev, st, c :: rest =>
    (match st with
      | .code => (heredocTag rules.heredocs (c :: rest)).toList
      | _ => []) ++ tagsFrom rules later (some c) (step rules later prev st c rest).1 rest

/-- The state after a line that is blank as a whole; `none` for a line that is
read character by character. -/
def wholeLine (rules : Rules) (later : List (List Char)) (st : St) (line : List Char) : Option St :=
  match st with
  | .ended => some .ended
  | .section => some (if closesSection rules.sections line then .code else .section)
  | .heredoc [] => some .code
  | .heredoc (tag :: more) =>
    some (if closesHeredoc rules.heredocs tag line then awaits rules.heredocs later more
      else .heredoc (tag :: more))
  | .code =>
    if opensSection rules.sections line then some .section
    else if endsCode rules.sections line then some .ended
    else none
  | _ => none

/-- The state entering the next line. `next` is the state after a line that
ends in code; kept strings and line comments end with their line. -/
def carry (next : St) : St → St
  | .block rule depth _ => .block rule depth 0
  | .triple quote _ => .triple quote 0
  | .text quote escapes _ => .text quote escapes 0
  | .section => .section
  | .ended => .ended
  | .heredoc tags => .heredoc tags
  -- The end of the line is one of its characters.
  | .long (left + 2) => .long (left + 1)
  | _ => next

/-- `cut` blanks the characters without changing how they are read. -/
def scanFrom (rules : Rules) (later : List (List Char)) :
    Option Char → St → (cut : Bool) → List Char → List Char × St
  | _, st, _, [] => ([], st)
  | prev, st, cut, c :: rest =>
    let next := step rules later prev st c rest
    let cut := cut || cuts rules st (c :: rest)
    let tail := scanFrom rules later (some c) next.1 cut rest
    ((if cut then ' ' else next.2) :: tail.1, tail.2)

def scanLine (rules : Rules) (later : List (List Char)) (st : St) (line : List Char) :
    List Char × St :=
  match wholeLine rules later st line with
  | some next => (List.replicate line.length ' ', next)
  | none =>
    let result := scanFrom rules later none st false line
    (result.1, carry (awaits rules.heredocs later (tagsFrom rules later none st line)) result.2)

def scanLines (rules : Rules) : St → List (List Char) → List (List Char)
  | _, [] => []
  | st, line :: rest =>
    let result := scanLine rules rest st line
    result.1 :: scanLines rules result.2 rest

/-- The state after a whole file. -/
def endState (rules : Rules) : St → List (List Char) → St
  | st, [] => st
  | st, line :: rest => endState rules (scanLine rules rest st line).2 rest

/-- The state at the top of a file. -/
def startState (rules : Rules) (lines : List (List Char)) : St :=
  match rules.template with
  | some rule => if 0 < ahead rule.closer [] lines then .block rule 0 0 else .code
  | none => .code

/-- Blank the comments, triple-quoted text and strings that span lines of a
whole file. -/
def scanText (rules : Rules) (lines : List (List Char)) : List (List Char) :=
  scanLines rules (startState rules lines) lines

/-! ## Shape: positions are kept and nothing is invented -/

theorem step_char (rules : Rules) (later : List (List Char)) (prev : Option Char) (st : St)
    (c : Char) (rest : List Char) :
    (step rules later prev st c rest).2 = c ∨ (step rules later prev st c rest).2 = ' ' := by
  unfold step stepCode verbatimNext
  repeat' split
  all_goals simp

theorem scanFrom_length (rules : Rules) (later : List (List Char)) (prev : Option Char) (st : St)
    (cut : Bool) (line : List Char) :
    (scanFrom rules later prev st cut line).1.length = line.length := by
  induction line generalizing prev st cut with
  | nil => rfl
  | cons c rest ih => simp [scanFrom, ih]

/-- Columns are preserved: a scanned line is as long as the original. -/
theorem scanLine_length (rules : Rules) (later : List (List Char)) (st : St) (line : List Char) :
    (scanLine rules later st line).1.length = line.length := by
  unfold scanLine
  split
  · simp
  · exact scanFrom_length rules later none st false line

/-- Line numbers are preserved. -/
theorem scanLines_length (rules : Rules) (st : St) (lines : List (List Char)) :
    (scanLines rules st lines).length = lines.length := by
  induction lines generalizing st with
  | nil => rfl
  | cons line rest ih => simp [scanLines, ih]

/-- No fabrication: every emitted character is the original or a blank. -/
theorem scanFrom_only_blanks (rules : Rules) (later : List (List Char)) (prev : Option Char)
    (st : St) (cut : Bool) (line : List Char) (i : Nat) :
    (scanFrom rules later prev st cut line).1[i]? = line[i]? ∨
      (scanFrom rules later prev st cut line).1[i]? = some ' ' := by
  induction line generalizing prev st cut i with
  | nil => simp [scanFrom]
  | cons c rest ih =>
    cases i with
    | zero =>
      simp only [scanFrom, List.getElem?_cons_zero]
      split
      · exact .inr rfl
      · rcases step_char rules later prev st c rest with h | h <;> simp [h]
    | succ i => simpa [scanFrom] using ih (some c) (step rules later prev st c rest).1 _ i

/-! ## Which quotes cross a line -/

/-- A string closed by `quote` may continue on the next line. -/
def Spans (rules : Rules) (quote : Char) (escapes : Bool) : Prop :=
  rules.spans.lookup quote = some escapes ∨
    (rules.verbatim = true ∧ quote = '"' ∧ escapes = false) ∨
    (rules.sigils = true ∧ escapes = true ∧ ∃ opener, sigilCloser opener = some quote)

/-- Every string of the family ends with its line. -/
def SingleLine (rules : Rules) : Prop :=
  rules.spans = [] ∧ rules.verbatim = false ∧ rules.sigils = false ∧ rules.literals = false

theorem strNext_ne_text (left : Nat) (quote : Char) (escapes : Bool) (skip : Nat) :
    strNext left ≠ .text quote escapes skip := by cases left <;> simp [strNext]

theorem longNext_ne_text (left : Nat) (quote : Char) (escapes : Bool) (skip : Nat) :
    longNext left ≠ .text quote escapes skip := by cases left <;> simp [longNext]

theorem tail_ne_text (left : Nat) (quote : Char) (escapes : Bool) (skip : Nat) :
    tail left ≠ .text quote escapes skip := by cases left <;> simp [tail]

/-- A string that spans lines opens only in a family that allows it, and only
when its closing quote is ahead. -/
theorem opensText_spec {rules : Rules} {later : List (List Char)} {c quote : Char}
    {rest : List Char} {escapes : Bool} {skip : Nat}
    (h : opensText rules later c rest = some (quote, escapes, skip)) :
    Spans rules quote escapes ∧ 0 < ahead [quote] (rest.drop skip) later := by
  simp only [opensText, Option.filter_eq_some_iff, decide_eq_true_eq] at h
  refine ⟨?_, h.2⟩
  have h := h.1
  split at h
  · next closer len hsigil =>
    simp only [Option.some.injEq, Prod.mk.injEq] at h
    obtain ⟨rfl, rfl, rfl⟩ := h
    simp only [opensSigil] at hsigil
    split at hsigil
    · next hrules =>
      simp only [Option.map_eq_some_iff, Option.bind_eq_some_iff, Prod.mk.injEq] at hsigil
      obtain ⟨_, ⟨opener, _, hcloser⟩, rfl, _⟩ := hsigil
      simp only [Bool.and_eq_true] at hrules
      exact .inr (.inr ⟨hrules.1.1, rfl, opener, hcloser⟩)
    · simp at hsigil
  · simp only [Option.map_eq_some_iff, Prod.mk.injEq] at h
    obtain ⟨_, hspan, rfl, rfl, rfl⟩ := h
    exact .inl hspan

theorem verbatimBody_rules {rules : Rules} {text : List Char} {found : Nat × List Char}
    (h : verbatimBody rules text = some found) : rules.verbatim = true := by
  cases hv : rules.verbatim with
  | true => rfl
  | false => simp [verbatimBody, hv] at h

theorem stepText_state (rules : Rules) (quote : Char) (escapes : Bool) (c : Char)
    (rest : List Char) :
    stepText rules quote escapes c rest = .code ∨
      ∃ skip, stepText rules quote escapes c rest = .text quote escapes skip := by
  unfold stepText
  repeat' split
  all_goals simp

theorem stepTriple_state (rules : Rules) (quote c : Char) (rest : List Char) :
    stepTriple rules quote c rest = tail 2 ∨
      ∃ skip, stepTriple rules quote c rest = .triple quote skip := by
  unfold stepTriple
  repeat' split
  all_goals simp

theorem stepBlock_state (rules : Rules) (later : List (List Char)) (rule : BlockRule) (depth : Nat)
    (c : Char) (rest : List Char) :
    (∃ left, stepBlock rules later rule depth c rest = tail left) ∨
      ∃ depth' skip, stepBlock rules later rule depth c rest = .block rule depth' skip := by
  unfold stepBlock
  repeat' split
  all_goals first
    | exact .inl ⟨_, rfl⟩
    | exact .inr ⟨_, _, rfl⟩

/-- A character enters a string that spans lines only through a quote the
family allows to span, or from inside that string. -/
theorem step_text_origin {rules : Rules} {later : List (List Char)} {prev : Option Char} {st : St}
    {c : Char} {rest : List Char} {quote : Char} {escapes : Bool} {skip : Nat}
    (h : (step rules later prev st c rest).1 = .text quote escapes skip) :
    Spans rules quote escapes ∨ ∃ before, st = .text quote escapes before := by
  cases st with
  | code =>
    left
    simp only [step, stepCode, verbatimNext] at h
    repeat' split at h
    all_goals first
      | exact absurd h (strNext_ne_text _ _ _ _)
      | exact absurd h (longNext_ne_text _ _ _ _)
      | simp at h
    · next hbody _ _ _ =>
      obtain ⟨rfl, rfl, _⟩ := h
      exact .inr (.inl ⟨verbatimBody_rules hbody, rfl, rfl⟩)
    · next htext =>
      obtain ⟨rfl, rfl, rfl⟩ := h
      exact (opensText_spec htext).1
  | str left => exact absurd h (strNext_ne_text _ _ _ _)
  | closing left => exact absurd h (tail_ne_text _ _ _ _)
  | long left => exact absurd h (longNext_ne_text _ _ _ _)
  | block rule depth left =>
    cases left with
    | succ left => simp [step] at h
    | zero =>
      simp only [step] at h
      rcases stepBlock_state rules later rule depth c rest with ⟨_, e⟩ | ⟨_, _, e⟩ <;> rw [e] at h
      · exact absurd h (tail_ne_text _ _ _ _)
      · simp at h
  | triple q left =>
    cases left with
    | succ left => simp [step] at h
    | zero =>
      simp only [step] at h
      rcases stepTriple_state rules q c rest with e | ⟨_, e⟩ <;> rw [e] at h
      · exact absurd h (tail_ne_text _ _ _ _)
      · simp at h
  | text q e left =>
    right
    cases left with
    | succ left => simp only [step, St.text.injEq] at h; exact ⟨_, by rw [h.1, h.2.1]⟩
    | zero =>
      simp only [step] at h
      rcases stepText_state rules q e c rest with e | ⟨_, e⟩ <;> rw [e] at h
      · simp at h
      · simp only [St.text.injEq] at h; exact ⟨_, by rw [h.1, h.2.1]⟩
  | _ => simp [step] at h

theorem scanFrom_text_origin {rules : Rules} {later : List (List Char)} (line : List Char) :
    ∀ {prev : Option Char} {st : St} {cut : Bool} {quote : Char} {escapes : Bool} {skip : Nat},
      (scanFrom rules later prev st cut line).2 = .text quote escapes skip →
        Spans rules quote escapes ∨ ∃ before, st = .text quote escapes before := by
  induction line with
  | nil => intro prev st cut quote escapes skip h; exact .inr ⟨skip, h⟩
  | cons c rest ih =>
    intro prev st cut quote escapes skip h
    rcases ih h with h | ⟨before, h⟩
    · exact .inl h
    · exact step_text_origin h

theorem awaits_state (heredocs : Heredocs) (later : List (List Char)) (tags : List Tag) :
    awaits heredocs later tags = .code ∨ ∃ more, awaits heredocs later tags = .heredoc more := by
  induction tags with
  | nil => exact .inl rfl
  | cons tag more ih =>
    unfold awaits
    split
    · exact .inr ⟨_, rfl⟩
    · exact ih

theorem wholeLine_inline {rules : Rules} {later : List (List Char)} {st next : St}
    {line : List Char} (h : wholeLine rules later st line = some next) :
    next = .code ∨ next = .section ∨ next = .ended ∨ ∃ tags, next = .heredoc tags := by
  unfold wholeLine at h
  repeat' split at h
  all_goals simp only [Option.some.injEq, reduceCtorEq] at h
  all_goals subst h
  all_goals try split
  all_goals try simp
  next tag more _ =>
    rcases awaits_state rules.heredocs later more with e | ⟨_, e⟩ <;> simp [e]

/-- A string is carried to the next line only when its quote may span lines,
or when the line began inside it. -/
theorem carried_string_origin {rules : Rules} {later : List (List Char)} {st : St}
    {line : List Char} {quote : Char} {escapes : Bool} {skip : Nat}
    (h : (scanLine rules later st line).2 = .text quote escapes skip) :
    Spans rules quote escapes ∨ ∃ before, st = .text quote escapes before := by
  unfold scanLine at h
  split at h
  · next hwhole => rcases wholeLine_inline hwhole with e | e | e | ⟨_, e⟩ <;> simp [e] at h
  · simp only at h
    generalize hr : (scanFrom rules later none st false line).2 = result at h
    generalize ha : awaits rules.heredocs later (tagsFrom rules later none st line) = next at h
    have hnext : ∀ q e s, next ≠ .text q e s := by
      intro q e s hq
      rcases awaits_state rules.heredocs later (tagsFrom rules later none st line) with h' | ⟨_, h'⟩
        <;> rw [ha, hq] at h' <;> simp at h'
    cases result with
    | text q e s =>
      simp only [carry, St.text.injEq] at h
      obtain ⟨rfl, rfl, _⟩ := h
      exact scanFrom_text_origin line hr
    | long left =>
      rcases left with _ | _ | left <;> simp only [carry] at h <;>
        first | exact absurd h (hnext _ _ _) | simp at h
    | _ => simp only [carry] at h; first | exact absurd h (hnext _ _ _) | simp at h

/-- Issue #184, refused citations: in every family, a line comment and a
string that was kept as code end with their line. -/
theorem kept_string_ends_with_line (rules : Rules) (later : List (List Char)) (st : St)
    (line : List Char) :
    (∀ left, (scanLine rules later st line).2 ≠ .str left) ∧
      (scanLine rules later st line).2 ≠ .line := by
  unfold scanLine
  split
  · next hwhole => rcases wholeLine_inline hwhole with e | e | e | ⟨_, e⟩ <;> simp [e]
  · simp only
    generalize (scanFrom rules later none st false line).2 = result
    rcases awaits_state rules.heredocs later (tagsFrom rules later none st line) with e | ⟨_, e⟩ <;>
      cases result with
      | long left => rcases left with _ | _ | left <;> simp [carry, e]
      | _ => simp [carry, e]

theorem step_long_origin {rules : Rules} {later : List (List Char)} {prev : Option Char} {st : St}
    {c : Char} {rest : List Char} {left : Nat}
    (h : (step rules later prev st c rest).1 = .long left) :
    rules.literals = true ∨ ∃ before, st = .long before := by
  have hstr : ∀ n, strNext n ≠ .long left := by intro n; cases n <;> simp [strNext]
  have htail : ∀ n, tail n ≠ .long left := by intro n; cases n <;> simp [tail]
  cases st with
  | long before => exact .inr ⟨before, rfl⟩
  | code =>
    left
    cases hl : rules.literals with
    | true => rfl
    | false =>
      exfalso
      simp only [step, stepCode, verbatimNext, opensBlood, hl, Bool.false_eq_true, ite_false] at h
      repeat' split at h
      all_goals first
        | exact absurd h (hstr _)
        | simp at h
  | str n => exact absurd h (hstr _)
  | closing n => exact absurd h (htail _)
  | block rule depth n =>
    cases n with
    | succ n => simp [step] at h
    | zero =>
      simp only [step] at h
      rcases stepBlock_state rules later rule depth c rest with ⟨_, e⟩ | ⟨_, _, e⟩ <;> rw [e] at h
      · exact absurd h (htail _)
      · simp at h
  | triple q n =>
    cases n with
    | succ n => simp [step] at h
    | zero =>
      simp only [step] at h
      rcases stepTriple_state rules q c rest with e | ⟨_, e⟩ <;> rw [e] at h
      · exact absurd h (htail _)
      · simp at h
  | text q e n =>
    cases n with
    | succ n => simp [step] at h
    | zero =>
      simp only [step] at h
      rcases stepText_state rules q e c rest with e | ⟨_, e⟩ <;> rw [e] at h <;> simp at h
  | _ => simp [step] at h

/-- Only Blood's literals are carried to the next line as `long`. -/
theorem carried_literal_origin {rules : Rules} {later : List (List Char)} {st : St}
    {line : List Char} {left : Nat} (h : (scanLine rules later st line).2 = .long left) :
    rules.literals = true ∨ ∃ before, st = .long before := by
  have hscan : ∀ (line : List Char) {prev : Option Char} {st : St} {cut : Bool} {left : Nat},
      (scanFrom rules later prev st cut line).2 = .long left →
        rules.literals = true ∨ ∃ before, st = .long before := by
    intro line
    induction line with
    | nil => intro prev st cut left h; exact .inr ⟨left, h⟩
    | cons c rest ih =>
      intro prev st cut left h
      rcases ih h with h | ⟨before, h⟩
      · exact .inl h
      · exact step_long_origin h
  unfold scanLine at h
  split at h
  · next hwhole => rcases wholeLine_inline hwhole with e | e | e | ⟨_, e⟩ <;> simp [e] at h
  · simp only at h
    generalize hr : (scanFrom rules later none st false line).2 = result at h
    rcases awaits_state rules.heredocs later (tagsFrom rules later none st line) with e | ⟨_, e⟩ <;>
      rw [e] at h <;>
      cases result with
      | long left => exact hscan line hr
      | _ => simp [carry] at h

/-- In a family whose strings end with their line, no quote on a line that
does not begin inside a string changes how the next line is read. Triple
quotes are another matter: see `multiline_opens_only_if_terminated`. -/
theorem quote_never_crosses_line {rules : Rules} (h : SingleLine rules)
    {later : List (List Char)} {st : St}
    (hst : ∀ quote escapes skip, st ≠ .text quote escapes skip) (line : List Char) :
    (∀ quote escapes skip, (scanLine rules later st line).2 ≠ .text quote escapes skip) ∧
      ((∀ left, st ≠ .long left) → ∀ left, (scanLine rules later st line).2 ≠ .long left) := by
  refine ⟨?_, fun hlong left hl => ?_⟩
  case refine_2 =>
    rcases carried_literal_origin hl with h' | ⟨before, h'⟩
    · simp [h.2.2.2] at h'
    · exact hlong _ h'
  intro quote escapes skip htext
  rcases carried_string_origin htext with h' | ⟨before, h'⟩
  · rcases h' with h' | ⟨h', _⟩ | ⟨h', _⟩
    · simp [h.1] at h'
    · simp [h.2.1] at h'
    · simp [h.2.2.1] at h'
  · exact hst _ _ _ h'

/-- The families that keep the single-line rule. -/
theorem single_line_families (family : Family) :
    SingleLine (rulesOf family) ↔ family ∈ [.cLike, .cpp, .cNested, .swift, .cQuoted, .groovy,
      .dart, .zig, .hash, .toml, .powershell, .cmake, .perl, .markdown, .ruby, .haskell,
      .lua, .markup, .fallback] := by
  cases family <;> simp [SingleLine, rulesOf]

/-- In Blood nothing but a literal of its own is carried to the next line. -/
theorem blood_carries_only_literals (quote : Char) (escapes : Bool) :
    ¬Spans (rulesOf .blood) quote escapes := by
  simp [Spans, rulesOf]

/-- An apostrophe opens a string that spans lines only in Elixir, PHP, R, SQL
and V. -/
theorem apostrophe_spans_only_in (family : Family) (escapes : Bool)
    (h : Spans (rulesOf family) '\'' escapes) : family ∈ [.elixir, .php, .r, .sql, .vlang] := by
  have hsigil : ∀ opener, sigilCloser opener ≠ some '\'' := by
    intro opener
    unfold sigilCloser
    split <;> decide
  cases family <;> simp_all [Spans, rulesOf, List.lookup]

/-- A comment marker or a comment opener in a string that spans lines is text. -/
theorem carried_string_ignores_comments (rules : Rules) (markers : List (List Char))
    (blocks : List BlockRule) (later : List (List Char)) (prev : Option Char) (quote : Char)
    (escapes : Bool) (skip : Nat) (c : Char) (rest : List Char) :
    step rules later prev (.text quote escapes skip) c rest =
      step { rules with lineMarkers := markers, blocks := blocks } later prev
        (.text quote escapes skip) c rest := by
  have hframe : ∀ hole c rest frames, frameStep rules hole c rest frames =
      frameStep { rules with lineMarkers := markers, blocks := blocks } hole c rest frames := by
    intro hole c rest frames
    cases frames with
    | nil => rfl
    | cons frame outer => cases frame <;> rfl
  have hclose : ∀ hole text frames skip, framesClose rules hole frames skip text =
      framesClose { rules with lineMarkers := markers, blocks := blocks } hole frames skip text := by
    intro hole text
    induction text with
    | nil => intro frames skip; cases frames <;> cases skip <;> rfl
    | cons c rest ih =>
      intro frames skip
      cases frames <;> cases skip <;> simp only [framesClose, ih, hframe]
  cases skip with
  | succ skip => rfl
  | zero => simp only [step, stepText, holeLength, holeOf, hclose]

/-- A string that spans lines ends only at its own quote. -/
theorem carried_string_ends_at_quote {rules : Rules} {later : List (List Char)}
    {prev : Option Char} {quote : Char} {escapes : Bool} {skip : Nat} {c : Char} {rest : List Char}
    (h : (step rules later prev (.text quote escapes skip) c rest).1 = .code) : c = quote := by
  cases skip with
  | succ skip => simp [step] at h
  | zero =>
    simp only [step, stepText] at h
    repeat' split at h
    all_goals simp_all

/-! ## What spans lines ends before the file does

A misread opener would otherwise hide the rest of the file. -/

/-- The terminator that a state waits for. -/
def terminatorOf : St → Option (List Char)
  | .block rule _ _ => if rule.toEnd then none else some rule.closer
  | .triple quote _ => some [quote, quote, quote]
  | .text quote _ _ => some [quote]
  | _ => none

theorem opensBlock_terminated {rules : Rules} {later : List (List Char)} {prev : Option Char}
    {text : List Char} {rule : BlockRule} {len : Nat}
    (h : opensBlock rules later prev text = some (rule, len)) :
    terminated later text rule len = true ∧
      (rule.nested = true → rule ∈ rules.blocks) := by
  unfold opensBlock at h
  split at h
  · next found hraw =>
    simp only [Option.some.injEq] at h
    subst h
    rw [Option.filter_eq_some_iff] at hraw
    refine ⟨hraw.2, fun hnested => ?_⟩
    exfalso
    have hraw := hraw.1
    unfold opensRaw longBracket at hraw
    simp only at hraw
    repeat' split at hraw
    all_goals simp_all
    all_goals grind
  · split at h
    · simp at h
    · simp only [Option.map_eq_some_iff, Prod.mk.injEq] at h
      obtain ⟨found, hfound, rfl, rfl⟩ := h
      have hp := List.find?_some hfound
      simp only [Bool.and_eq_true] at hp
      exact ⟨hp.2, fun _ => List.mem_of_find?_eq_some hfound⟩

theorem occurrences_drop_le (word text : List Char) (n : Nat) :
    occurrences word (text.drop n) ≤ occurrences word text := by
  induction n generalizing text with
  | zero => simp
  | succ n ih =>
    cases text with
    | nil => simp
    | cons c rest =>
      simp only [List.drop_succ_cons, occurrences]
      exact Nat.le_trans (ih rest) (Nat.le_add_left _ _)

theorem ahead_drop_le (word text : List Char) (later : List (List Char)) (n : Nat) :
    ahead word (text.drop n) later ≤ ahead word text later :=
  Nat.add_le_add_right (occurrences_drop_le word text n) _

theorem opensRaw_length {style : RawStyle} {text : List Char} {rule : BlockRule} {len : Nat}
    (h : opensRaw style text = some (rule, len)) : 0 < len := by
  unfold opensRaw longBracket at h
  simp only at h
  repeat' split at h
  all_goals simp_all
  all_goals grind

/-- Every block-comment opener of the family has a character. -/
def HasOpeners (rules : Rules) : Prop := ∀ rule ∈ rules.blocks, rule.opener ≠ []

theorem opensBlock_length {rules : Rules} (hr : HasOpeners rules) {later : List (List Char)}
    {prev : Option Char} {text : List Char} {rule : BlockRule} {len : Nat}
    (h : opensBlock rules later prev text = some (rule, len)) : 0 < len := by
  unfold opensBlock at h
  split at h
  · next found hraw =>
    simp only [Option.some.injEq] at h
    subst h
    exact opensRaw_length (Option.filter_eq_some_iff.mp hraw).1
  · split at h
    · simp at h
    · simp only [Option.map_eq_some_iff, Prod.mk.injEq] at h
      obtain ⟨found, hfound, rfl, rfl⟩ := h
      exact List.length_pos_iff.mpr (hr _ (List.mem_of_find?_eq_some hfound))

theorem verbatimBody_drop {rules : Rules} {c : Char} {rest body : List Char} {len : Nat}
    (h : verbatimBody rules (c :: rest) = some (len, body)) : body = rest.drop (len - 1) := by
  unfold verbatimBody at h
  split at h
  · split at h
    · next heq =>
      simp only [List.cons.injEq] at heq
      simp only [Option.some.injEq, Prod.mk.injEq] at h
      obtain ⟨rfl, rfl⟩ := h
      simp [heq.2]
    · next heq =>
      simp only [List.cons.injEq] at heq
      simp only [Option.some.injEq, Prod.mk.injEq] at h
      obtain ⟨rfl, rfl⟩ := h
      simp [heq.2]
    · simp at h
  · simp at h

/-- A comment, a triple-quoted text or a string that spans lines opens only
when its terminator occurs later in the file. Otherwise its opener is read as
ordinary code. -/
theorem multiline_opens_only_if_terminated {rules : Rules} (hr : HasOpeners rules)
    {later : List (List Char)} {prev : Option Char} {c : Char} {rest word : List Char}
    (h : terminatorOf (step rules later prev .code c rest).1 = some word) :
    0 < ahead word rest later := by
  have hstr : ∀ left, terminatorOf (strNext left) = none := by
    intro left; cases left <;> rfl
  have hlong : ∀ left, terminatorOf (longNext left) = none := by
    intro left; cases left <;> rfl
  simp only [step, stepCode, verbatimNext] at h
  split at h
  · next rule len hblock =>
    have hterm := (opensBlock_terminated hblock).1
    simp only [terminatorOf] at h
    split at h
    · simp at h
    · next hend =>
      simp only [Option.some.injEq] at h
      subst h
      simp only [terminated, hend, Bool.false_or, decide_eq_true_eq] at hterm
      cases len with
      | zero => exact absurd (opensBlock_length hr hblock) (by simp)
      | succ len =>
        exact Nat.lt_of_lt_of_le hterm (by simpa using ahead_drop_le rule.closer rest later len)
  · split at h
    · simp [terminatorOf] at h
    · split at h
      · next len body hbody =>
        split at h
        · simp [hstr] at h
        · split at h
          · next hahead =>
            simp only [terminatorOf, Option.some.injEq] at h
            subst h
            rw [verbatimBody_drop hbody] at hahead
            exact Nat.lt_of_lt_of_le hahead (ahead_drop_le _ _ _ _)
          · simp [terminatorOf] at h
      · split at h
        · simp [hstr] at h
        · simp [hlong] at h
        · split at h
          · next htriple =>
            simp only [terminatorOf, Option.some.injEq] at h
            subst h
            simp only [opensTriple, Bool.and_eq_true, decide_eq_true_eq] at htriple
            exact Nat.lt_of_lt_of_le htriple.2 (ahead_drop_le _ _ _ _)
          · split at h
            · simp [hstr] at h
            · split at h
              · next htext =>
                simp only [terminatorOf, Option.some.injEq] at h
                subst h
                exact Nat.lt_of_lt_of_le (opensText_spec htext).2 (ahead_drop_le _ _ _ _)
              · simp [terminatorOf] at h

/-- A closer of two different characters, which cannot overlap itself. -/
def twoChars : List Char → Bool
  | [a, b] => a != b
  | _ => false

/-- What the next theorems need of a family: comments that nest have a closer
of two different characters, and a comment holds no strings. -/
structure Closing (rules : Rules) : Prop where
  openers : HasOpeners rules
  closers : ∀ rule ∈ rules.blocks, rule.nested = true → twoChars rule.closer = true
  tokens : rules.tokensInBlocks = false
  template : ∀ rule ∈ rules.template, rule.nested = false

/-- OCaml and F# are the exceptions: a string in their comments can hold the
closer that the comment was counting on. -/
theorem closing_families (family : Family) :
    Closing (rulesOf family) ↔ family ∉ [.ocaml, .fsharp] := by
  constructor
  · intro h hmem
    have := h.tokens
    simp only [List.mem_cons, List.not_mem_nil, or_false] at hmem
    rcases hmem with rfl | rfl <;> simp [rulesOf] at this
  · intro h
    cases family <;> first
      | exact ⟨by unfold HasOpeners; decide, by decide, rfl, by decide⟩
      | simp at h

theorem every_family_has_openers (family : Family) : HasOpeners (rulesOf family) := by
  cases family <;> (unfold HasOpeners; decide)

/-- Enough closers are ahead of `text` to end the comment. -/
def Closable (rules : Rules) (later : List (List Char)) (text : List Char) : St → Prop
  | .block rule depth skip => rule.toEnd = true ∨
      ((rule.nested = true → rule ∈ rules.blocks) ∧ (rule.nested = true ∨ depth = 0) ∧
        depth < ahead rule.closer (text.drop skip) later)
  | .long left => left ≤ (joined text later).length
  | _ => True

theorem lengthBefore_le {word text : List Char} {len : Nat}
    (h : lengthBefore word text = some len) : len + word.length ≤ text.length := by
  induction text generalizing len with
  | nil => simp [lengthBefore] at h
  | cons c rest ih =>
    unfold lengthBefore at h
    split at h
    · next hp =>
      simp only [Option.some.injEq] at h
      subst h
      simpa using (List.isPrefixOf_iff_prefix.mp hp).length_le
    · simp only [Option.map_eq_some_iff] at h
      obtain ⟨before, hb, rfl⟩ := h
      have := ih hb
      simp only [List.length_cons]
      omega

theorem stringClose_le {quote : Char} :
    ∀ (text : List Char) {len : Nat}, stringClose quote text = some len → len ≤ text.length
  | [], _, h => by simp [stringClose] at h
  | [c], _, h => by
    simp only [stringClose] at h
    split at h
    · simp only [Option.some.injEq] at h
      simp [← h]
    · simp at h
  | c :: d :: rest, _, h => by
    simp only [stringClose] at h
    split at h
    · simp only [Option.map_eq_some_iff] at h
      obtain ⟨before, hb, rfl⟩ := h
      have := stringClose_le rest hb
      simp only [List.length_cons]
      omega
    · split at h
      · simp only [Option.some.injEq] at h
        simp [← h]
      · simp only [Option.map_eq_some_iff] at h
        obtain ⟨before, hb, rfl⟩ := h
        have := stringClose_le (d :: rest) hb
        simp only [List.length_cons] at *
        omega

theorem piecesClose_le (text : List Char) :
    ∀ {prev : Option Char} {pieces : List Piece} {skip len : Nat},
      piecesClose prev pieces skip text = some len → len ≤ text.length := by
  induction text with
  | nil =>
    intro prev pieces skip len h
    cases pieces <;> cases skip <;> simp_all [piecesClose]
  | cons c rest ih =>
    intro prev pieces skip len h
    cases skip with
    | succ skip =>
      simp only [piecesClose, Option.map_eq_some_iff] at h
      obtain ⟨before, hb, rfl⟩ := h
      simpa using ih hb
    | zero =>
      cases pieces with
      | nil => simp only [piecesClose, Option.some.injEq] at h; omega
      | cons piece outer =>
        simp only [piecesClose, Option.map_eq_some_iff] at h
        obtain ⟨before, hb, rfl⟩ := h
        simpa using ih hb

theorem prefixedClose_le {prev : Option Char} {c : Char} {rest : List Char} {found : Nat × Bool}
    (h : prefixedClose prev c rest = some found) : found.1 ≤ rest.length := by
  unfold prefixedClose at h
  split at h
  · simp at h
  · split at h
    · simp only at h
      split at h
      · next body hbody =>
        simp only [Option.map_eq_some_iff] at h
        obtain ⟨len, hlen, rfl⟩ := h
        have hle := lengthBefore_le hlen
        have := congrArg List.length hbody
        simp only [List.length_drop, List.length_cons] at this hle ⊢
        omega
      · simp at h
    · split at h
      · split at h
        · simp only [Option.map_eq_some_iff] at h
          obtain ⟨len, hlen, rfl⟩ := h
          simpa using stringClose_le _ hlen
        · simp at h
      · simp at h

/-- A literal of Blood opens only when it closes before the file ends. -/
theorem bloodLiteral_le {prev : Option Char} {c : Char} {rest : List Char} {found : Nat × Bool}
    (h : bloodLiteral prev c rest = some found) : found.1 ≤ rest.length := by
  unfold bloodLiteral at h
  split at h
  · split at h
    · next left hl =>
      simp only [Option.some.injEq] at h
      subst h
      split at hl
      · exact piecesClose_le _ hl
      · simp at hl
    · simp only [Option.map_eq_some_iff] at h
      obtain ⟨len, hlen, rfl⟩ := h
      exact piecesClose_le _ hlen
  · exact prefixedClose_le h

theorem opensBlood_le {rules : Rules} {later : List (List Char)} {prev : Option Char} {c : Char}
    {rest : List Char} {left : Nat} {kept : Bool}
    (h : opensBlood rules later prev c rest = some (left, kept)) :
    left ≤ (joined rest later).length := by
  unfold opensBlood at h
  split at h
  · simp only [Option.map_eq_some_iff, Prod.mk.injEq] at h
    obtain ⟨found, hf, rfl, _⟩ := h
    exact bloodLiteral_le hf
  · simp at h

theorem longNext_closable {rules : Rules} {later : List (List Char)} {text : List Char}
    {left : Nat} (h : left ≤ (joined text later).length) :
    Closable rules later text (longNext left) := by
  cases left with
  | zero => trivial
  | succ left => exact h

theorem tail_closable (rules : Rules) (later : List (List Char)) (text : List Char) (left : Nat) :
    Closable rules later text (tail left) := by cases left <;> trivial

theorem strNext_closable (rules : Rules) (later : List (List Char)) (text : List Char)
    (left : Nat) : Closable rules later text (strNext left) := by cases left <;> trivial

theorem stepBlock_closable {rules : Rules} (hr : Closing rules) {later : List (List Char)}
    {rule : BlockRule} {depth : Nat} {c : Char} {rest : List Char}
    (h : Closable rules later (c :: rest) (.block rule depth 0)) :
    Closable rules later rest (stepBlock rules later rule depth c rest) := by
  unfold stepBlock
  simp only [blockToken, hr.tokens, Bool.false_eq_true, ite_false]
  rcases h with h | ⟨hmem, hnest, hahead⟩
  · repeat' split
    all_goals first
      | exact tail_closable _ _ _ _
      | exact .inl h
  · simp only [List.drop_zero] at hahead
    split
    · next hprefix =>
      split
      · exact tail_closable _ _ _ _
      · next depth =>
        refine .inr ⟨hmem, .inl (by simpa using hnest), ?_⟩
        have hnested : rule.nested = true := by simpa using hnest
        have htwo := hr.closers rule (hmem hnested) hnested
        generalize rule.closer = closer at *
        match closer, htwo with
        | [a, b], htwo =>
          simp only [twoChars, bne_iff_ne] at htwo
          cases rest with
          | nil => simp at hprefix
          | cons d rest =>
            simp only [List.isPrefixOf_cons_cons, Bool.and_eq_true, beq_iff_eq, ahead,
              occurrences] at hprefix hahead ⊢
            obtain ⟨rfl, rfl, _⟩ := hprefix
            simp [htwo] at hahead ⊢
            omega
    · split
      · next hopen =>
        simp only [Bool.and_eq_true, decide_eq_true_eq] at hopen
        refine .inr ⟨hmem, .inl hopen.1.1, ?_⟩
        have hne := hr.openers rule (hmem hopen.1.1)
        generalize rule.opener = opener at *
        cases opener with
        | nil => exact absurd rfl hne
        | cons a opener => simpa using hopen.2
      · next hprefix _ =>
        refine .inr ⟨hmem, hnest, ?_⟩
        simpa [ahead, occurrences, hprefix] using hahead

theorem stepCode_closable {rules : Rules} (hr : Closing rules) {later : List (List Char)}
    {prev : Option Char} {c : Char} {rest : List Char} :
    Closable rules later rest (stepCode rules later prev c rest).1 := by
  unfold stepCode verbatimNext
  split
  · next rule len hblock =>
    obtain ⟨hterm, hmem⟩ := opensBlock_terminated hblock
    simp only [terminated, Bool.or_eq_true, decide_eq_true_eq] at hterm
    refine hterm.imp_right fun hterm => ⟨hmem, .inr rfl, ?_⟩
    cases len with
    | zero => exact absurd (opensBlock_length hr.openers hblock) (by simp)
    | succ len => simpa using hterm
  · repeat' split
    all_goals first
      | exact strNext_closable _ _ _ _
      | (next h => exact longNext_closable (opensBlood_le h))
      | trivial

theorem step_closable {rules : Rules} (hr : Closing rules) {later : List (List Char)}
    {prev : Option Char} {st : St} {c : Char} {rest : List Char}
    (h : Closable rules later (c :: rest) st) :
    Closable rules later rest (step rules later prev st c rest).1 := by
  cases st with
  | code => exact stepCode_closable hr
  | str left => exact strNext_closable _ _ _ _
  | closing left => exact tail_closable _ _ _ _
  | long left =>
    refine longNext_closable ?_
    simp only [Closable, joined, List.cons_append, List.length_cons] at h ⊢
    omega
  | block rule depth left =>
    cases left with
    | succ left => simpa [step, Closable] using h
    | zero => exact stepBlock_closable hr h
  | triple q left =>
    cases left with
    | succ left => trivial
    | zero =>
      simp only [step]
      rcases stepTriple_state rules q c rest with e | ⟨_, e⟩ <;> rw [e]
      · exact tail_closable _ _ _ _
      · trivial
  | text q e left =>
    cases left with
    | succ left => trivial
    | zero =>
      simp only [step]
      rcases stepText_state rules q e c rest with e | ⟨_, e⟩ <;> rw [e] <;> trivial
  | _ => trivial

theorem scanFrom_closable {rules : Rules} (hr : Closing rules) {later : List (List Char)}
    (line : List Char) : ∀ {prev : Option Char} {st : St} {cut : Bool},
      Closable rules later line st →
        Closable rules later [] (scanFrom rules later prev st cut line).2 := by
  induction line with
  | nil => intro prev st cut h; exact h
  | cons c rest ih => intro prev st cut h; exact ih (step_closable hr h)

/-- States inside a line. -/
def Inline : St → Prop
  | .section | .ended | .heredoc _ => False
  | _ => True

theorem strNext_inline (left : Nat) : Inline (strNext left) := by
  cases left <;> simp [strNext, Inline]

theorem longNext_inline (left : Nat) : Inline (longNext left) := by
  cases left <;> simp [longNext, Inline]

theorem tail_inline (left : Nat) : Inline (tail left) := by
  cases left <;> simp [tail, Inline]

theorem step_inline {rules : Rules} {later : List (List Char)} {prev : Option Char} {st : St}
    (hst : Inline st) (c : Char) (rest : List Char) :
    Inline (step rules later prev st c rest).1 := by
  cases st with
  | code =>
    simp only [step, stepCode, verbatimNext]
    repeat' split
    all_goals first
      | exact strNext_inline _
      | exact longNext_inline _
      | trivial
  | str left => exact strNext_inline _
  | closing left => exact tail_inline _
  | long left => exact longNext_inline _
  | block rule depth left =>
    cases left with
    | succ left => trivial
    | zero =>
      simp only [step]
      rcases stepBlock_state rules later rule depth c rest with ⟨_, e⟩ | ⟨_, _, e⟩ <;> rw [e]
      · exact tail_inline _
      · trivial
  | triple q left =>
    cases left with
    | succ left => trivial
    | zero =>
      simp only [step]
      rcases stepTriple_state rules q c rest with e | ⟨_, e⟩ <;> rw [e]
      · exact tail_inline _
      · trivial
  | text q e left =>
    cases left with
    | succ left => trivial
    | zero =>
      simp only [step]
      rcases stepText_state rules q e c rest with e | ⟨_, e⟩ <;> rw [e] <;> trivial
  | line => trivial
  | _ => exact hst.elim

theorem scanFrom_inline {rules : Rules} {later : List (List Char)} (line : List Char) :
    ∀ {prev : Option Char} {st : St}, Inline st →
      ∀ cut, Inline (scanFrom rules later prev st cut line).2 := by
  induction line with
  | nil => intro prev st hst cut; exact hst
  | cons c rest ih => intro prev st hst cut; exact ih (step_inline hst c rest) _

/-- A line that is read character by character begins in a state inside a line. -/
theorem wholeLine_none {rules : Rules} {later : List (List Char)} {st : St} {line : List Char}
    (h : wholeLine rules later st line = none) : Inline st := by
  cases st with
  | heredoc tags => cases tags <;> simp [wholeLine] at h
  | «section» | ended => simp [wholeLine] at h
  | _ => trivial

/-- What holds between two lines: an open comment has enough closers in the
lines below, and an open heredoc has its closing line there. -/
def Settled (rules : Rules) (later : List (List Char)) : St → Prop
  | .heredoc tags => ∃ tag more, tags = tag :: more ∧
      later.any (closesHeredoc rules.heredocs tag) = true
  | .block rule depth skip => skip = 0 ∧ Closable rules later [] (.block rule depth skip)
  | .long left => left < (joined [] later).length
  | st => Closable rules later [] st

theorem awaits_settled (rules : Rules) (later : List (List Char)) (tags : List Tag) :
    Settled rules later (awaits rules.heredocs later tags) := by
  induction tags with
  | nil => trivial
  | cons tag more ih =>
    unfold awaits
    split
    · next h => exact ⟨tag, more, rfl, h⟩
    · exact ih

theorem scanLine_settled {rules : Rules} (hr : Closing rules) {later : List (List Char)}
    {st : St} {line : List Char} (h : Settled rules (line :: later) st) :
    Settled rules later (scanLine rules later st line).2 := by
  unfold scanLine
  split
  · next next hwhole =>
    cases st with
    | heredoc tags =>
      obtain ⟨tag, more, rfl, htag⟩ := h
      simp only [wholeLine, Option.some.injEq] at hwhole
      subst hwhole
      split
      · exact awaits_settled _ _ _
      · next hline =>
        simp only [List.any_cons, hline, Bool.false_or] at htag
        exact ⟨tag, more, rfl, htag⟩
    | _ =>
      simp only [wholeLine] at hwhole
      repeat' split at hwhole
      all_goals simp only [Option.some.injEq, reduceCtorEq] at hwhole
      all_goals subst hwhole
      all_goals try split
      all_goals trivial
  · next hwhole =>
    have hclosable : Closable rules later line st := by
      cases st with
      | block rule depth skip =>
        obtain ⟨rfl, h⟩ := h
        exact h.imp_right fun h => ⟨h.1, h.2.1, by simpa [ahead, occurrences] using h.2.2⟩
      | long left =>
        simp only [Settled, joined, List.nil_append, List.flatMap_cons, List.cons_append,
          List.length_cons] at h
        exact Nat.le_of_lt_succ h
      | _ => trivial
    have hnext := scanFrom_closable hr (prev := none) (cut := false) line hclosable
    have hinline := scanFrom_inline (rules := rules) (later := later) (prev := none) line
      (wholeLine_none hwhole) false
    simp only
    generalize (scanFrom rules later none st false line).2 = result at hnext hinline
    cases result with
    | block rule depth skip => exact ⟨rfl, by simpa [Closable] using hnext⟩
    | heredoc tags => exact hinline.elim
    | long left =>
      match left, hnext with
      | 0, _ | 1, _ => exact awaits_settled _ _ _
      | left + 2, hnext => exact hnext
    | _ => first
      | exact awaits_settled _ _ _
      | trivial

theorem endState_settled {rules : Rules} (hr : Closing rules) (lines : List (List Char)) :
    ∀ {st : St}, Settled rules lines st → Settled rules [] (endState rules st lines) := by
  induction lines with
  | nil => intro st h; exact h
  | cons line rest ih => intro st h; exact ih (scanLine_settled hr h)

theorem startState_settled {rules : Rules} (hr : Closing rules) (lines : List (List Char)) :
    Settled rules lines (startState rules lines) := by
  unfold startState
  split
  · next rule htemplate =>
    split
    · next h => exact ⟨rfl, .inr ⟨by simp [hr.template rule htemplate], .inr rfl, h⟩⟩
    · trivial
  · trivial

/-- No file ends inside a comment, a raw text, a literal of Blood or a heredoc that
the scanner opened, so a misread opener never hides the rest of a file. The exception is
the text after PHP's `?>`, which needs no end. -/
theorem file_ends_outside_comments {rules : Rules} (hr : Closing rules)
    (lines : List (List Char)) :
    (∀ rule depth skip, endState rules (startState rules lines) lines = .block rule depth skip →
      rule.toEnd = true) ∧
      (∀ tags, endState rules (startState rules lines) lines ≠ .heredoc tags) ∧
      ∀ left, endState rules (startState rules lines) lines ≠ .long left := by
  have h := endState_settled hr lines (startState_settled hr lines)
  generalize endState rules (startState rules lines) lines = last at h
  refine ⟨?_, ?_, ?_⟩
  · rintro rule depth skip rfl
    rcases h.2 with h | ⟨_, _, h⟩
    · exact h
    · simp [ahead, occurrences] at h
  · rintro tags rfl
    obtain ⟨_, _, _, h⟩ := h
    simp at h
  · rintro left rfl
    simp [Settled, joined] at h

/-! ## Families where every line stands alone -/

/-- Families with no construct that reaches the next line. -/
structure LineLocal (rules : Rules) : Prop where
  blocks : rules.blocks = []
  raw : rules.raw = .none
  triple : rules.triple = .none
  spans : rules.spans = []
  verbatim : rules.verbatim = false
  literals : rules.literals = false
  sigils : rules.sigils = false
  sections : rules.sections = .none
  heredocs : rules.heredocs = .none
  template : rules.template = none

/-- States a line-local family can be in. -/
def Local : St → Prop
  | .code | .str _ | .line => True
  | _ => False

theorem strNext_local (left : Nat) : Local (strNext left) := by
  cases left <;> simp [strNext, Local]

theorem step_local {rules : Rules} (h : LineLocal rules) {later : List (List Char)}
    {prev : Option Char} {st : St} (hst : Local st) (c : Char) (rest : List Char) :
    Local (step rules later prev st c rest).1 := by
  cases st with
  | code =>
    have hb : opensBlock rules later prev (c :: rest) = none := by
      simp [opensBlock, opensRaw, h.raw, h.blocks]
    have hv : verbatimBody rules (c :: rest) = none := by simp [verbatimBody, h.verbatim]
    have ht : opensTriple rules later (c :: rest) = false := by simp [opensTriple, h.triple]
    have hs : opensText rules later c rest = none := by
      simp [opensText, opensSigil, h.sigils, h.spans]
    have hl : opensBlood rules later prev c rest = none := by simp [opensBlood, h.literals]
    simp only [step, stepCode, hb, hv, ht, hs, hl]
    repeat' split
    all_goals first
      | exact strNext_local _
      | trivial
      | contradiction
  | str left => exact strNext_local _
  | line => trivial
  | _ => exact hst.elim

theorem scanFrom_local {rules : Rules} (h : LineLocal rules) {later : List (List Char)}
    (line : List Char) : ∀ {prev : Option Char} {st : St}, Local st →
      ∀ cut, Local (scanFrom rules later prev st cut line).2 := by
  induction line with
  | nil => intro prev st hst cut; exact hst
  | cons c rest ih => intro prev st hst cut; exact ih (step_local h hst c rest) _

theorem tagsFrom_nil {rules : Rules} (h : rules.heredocs = .none) (later : List (List Char))
    (line : List Char) : ∀ prev st, tagsFrom rules later prev st line = [] := by
  induction line with
  | nil => intro prev st; rfl
  | cons c rest ih => intro prev st; cases st <;> simp [tagsFrom, h, heredocTag, ih]

theorem carry_local {st : St} (hst : Local st) : carry .code st = .code := by
  cases st <;> first | rfl | exact hst.elim

theorem scanLine_local {rules : Rules} (h : LineLocal rules) (later : List (List Char))
    (line : List Char) : (scanLine rules later .code line).2 = .code := by
  simp only [scanLine, wholeLine, h.sections, opensSection, endsCode, Bool.false_eq_true,
    ite_false, tagsFrom_nil h.heredocs, awaits]
  exact carry_local (scanFrom_local h line (st := .code) trivial false)

/-- Where a step does not look at the lines below. -/
theorem step_ignores_later {rules : Rules} (h : LineLocal rules) (later : List (List Char))
    (prev : Option Char) {st : St} (hst : Local st) (c : Char) (rest : List Char) :
    step rules later prev st c rest = step rules [] prev st c rest := by
  cases st with
  | code =>
    have hb : ∀ later, opensBlock rules later prev (c :: rest) = none := by
      simp [opensBlock, opensRaw, h.raw, h.blocks]
    have hv : verbatimBody rules (c :: rest) = none := by simp [verbatimBody, h.verbatim]
    have ht : ∀ later, opensTriple rules later (c :: rest) = false := by
      simp [opensTriple, h.triple]
    have hs : ∀ later, opensText rules later c rest = none := by
      simp [opensText, opensSigil, h.sigils, h.spans]
    have hl : ∀ later, opensBlood rules later prev c rest = none := by
      simp [opensBlood, h.literals]
    simp only [step, stepCode, hb, hv, ht, hs, hl]
  | str left => rfl
  | line => rfl
  | _ => exact hst.elim

theorem scanFrom_ignores_later {rules : Rules} (h : LineLocal rules) (later : List (List Char))
    (line : List Char) : ∀ {prev : Option Char} {st : St}, Local st →
      ∀ cut, scanFrom rules later prev st cut line = scanFrom rules [] prev st cut line := by
  induction line with
  | nil => intro prev st hst cut; rfl
  | cons c rest ih =>
    intro prev st hst cut
    simp only [scanFrom, step_ignores_later h later prev hst c rest]
    rw [ih (step_local h hst c rest)]

/-- In a line-local family every line is scanned on its own: no other line
can change how a cited line is read. -/
theorem lines_independent {rules : Rules} (h : LineLocal rules) (lines : List (List Char)) :
    scanText rules lines = lines.map (fun line => (scanLine rules [] .code line).1) := by
  have hstart : startState rules lines = .code := by simp [startState, h.template]
  have hline : ∀ later line, (scanLine rules later .code line).1 =
      (scanLine rules [] .code line).1 := by
    intro later line
    simp only [scanLine, wholeLine, h.sections, opensSection, endsCode, Bool.false_eq_true,
      ite_false, scanFrom_ignores_later h later line (st := .code) trivial]
  unfold scanText
  rw [hstart]
  clear hstart
  induction lines with
  | nil => rfl
  | cons line rest ih => simp [scanLines, scanLine_local h, hline rest line, ih]

/-- Zig is line-local. Gleam and Blood are not: their strings span lines. -/
theorem zig_is_line_local : LineLocal (rulesOf .zig) :=
  ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩

theorem gleam_and_blood_are_not_line_local :
    ¬LineLocal (rulesOf .gleam) ∧ ¬LineLocal (rulesOf .blood) :=
  ⟨fun h => by simpa [rulesOf] using h.spans, fun h => by simpa [rulesOf] using h.literals⟩

/-! ## Commented text never survives -/

/-- Inside a line comment everything is blank. -/
theorem line_comment_blank (rules : Rules) (later : List (List Char)) (prev : Option Char)
    (cut : Bool) (line : List Char) :
    scanFrom rules later prev .line cut line = (List.replicate line.length ' ', .line) := by
  induction line generalizing prev cut with
  | nil => rfl
  | cons c rest ih => simp [scanFrom, step, ih, List.replicate_succ]

/-- Once the line is cut everything is blank, whatever is read. -/
theorem cut_blank (rules : Rules) (later : List (List Char)) (prev : Option Char) (st : St)
    (line : List Char) :
    (scanFrom rules later prev st true line).1 = List.replicate line.length ' ' := by
  induction line generalizing prev st with
  | nil => rfl
  | cons c rest ih => simp [scanFrom, ih, List.replicate_succ]

/-- From a line-comment marker to the end of the line everything is blank,
in code and also inside a kept string (fail closed). The marker must not
be the start of a block comment, which has its own rule. -/
theorem marker_blanks_rest (rules : Rules) (later : List (List Char)) (prev : Option Char) (st : St)
    (hst : st = .code ∨ ∃ left, st = .str left)
    (cut : Bool) (c : Char) (rest : List Char) (hm : hasMarker rules (c :: rest) = true)
    (hb : opensBlock rules later prev (c :: rest) = none) :
    (scanFrom rules later prev st cut (c :: rest)).1 = List.replicate (rest.length + 1) ' ' := by
  rcases hst with rfl | ⟨left, rfl⟩
  · simp [scanFrom, step, stepCode, hm, hb, line_comment_blank, List.replicate_succ]
  · simp [scanFrom, cuts, hm, cut_blank, List.replicate_succ]

/-- An open block comment emits only blanks for as long as it stays open. -/
theorem block_step_blank (rules : Rules) (later : List (List Char)) (prev : Option Char)
    (rule : BlockRule) (depth skip : Nat) (c : Char) (rest : List Char) :
    (step rules later prev (.block rule depth skip) c rest).2 = ' ' := by
  cases skip <;> rfl

/-- Triple-quoted text emits only blanks. -/
theorem triple_step_blank (rules : Rules) (later : List (List Char)) (prev : Option Char)
    (quote : Char) (skip : Nat) (c : Char) (rest : List Char) :
    (step rules later prev (.triple quote skip) c rest).2 = ' ' := by
  cases skip <;> rfl

/-- Issue #184, strings that span lines: such a string emits only blanks. -/
theorem carried_string_blank (rules : Rules) (later : List (List Char)) (prev : Option Char)
    (quote : Char) (escapes : Bool) (skip : Nat) (c : Char) (rest : List Char) :
    (step rules later prev (.text quote escapes skip) c rest).2 = ' ' := by
  cases skip <;> rfl

/-- A line that is part of a Ruby or Perl section, of a heredoc, or of the
data after the program is blank. -/
theorem whole_line_blank {rules : Rules} {later : List (List Char)} {st next : St}
    {line : List Char} (h : wholeLine rules later st line = some next) :
    (scanLine rules later st line).1 = List.replicate line.length ' ' := by
  simp [scanLine, h]

/-- Ruby `=begin` and Perl POD open only at the start of a line: `x=begin`
never hides the lines below it. -/
theorem section_opens_at_line_start {rules : Rules} {later : List (List Char)} {line : List Char}
    (h : (scanLine rules later .code line).2 = .section) :
    opensSection rules.sections line = true := by
  cases ho : opensSection rules.sections line with
  | true => rfl
  | false =>
    exfalso
    unfold scanLine at h
    split at h
    · next hwhole =>
      simp only [wholeLine, ho, Bool.false_eq_true, ite_false] at hwhole
      split at hwhole <;> simp_all
    · have hinline := scanFrom_inline (rules := rules) (later := later) (prev := none) line
        (st := .code) trivial false
      simp only at h
      generalize (scanFrom rules later none .code false line).2 = result at h hinline
      rcases awaits_state rules.heredocs later (tagsFrom rules later none .code line) with e | ⟨_, e⟩
        <;> rw [e] at h
        <;> cases result with
          | long left => rcases left with _ | _ | left <;> simp [carry] at h
          | _ => simp only [carry] at h <;> first | exact hinline.elim | simp at h

/-! ## Families -/

theorem unknown_file_is_fallback : familyOf none none = .fallback := rfl

/-- A known file name decides before its extension: `CMakeLists.txt` is CMake. -/
theorem name_decides_first (stem : String) (extension : Option String) (family : Family)
    (h : lookupFamily familyNames (some stem) = some family) :
    familyOf (some stem) extension = family := by
  simp [familyOf, h]

/-- No extension is listed under two families, so table order is irrelevant. -/
theorem family_extensions_unique :
    (familyExtensions.flatMap (·.2)).Nodup := by decide

/-! ## The cases reported in issue #184 -/

def visible (family : Family) (lines : List String) : List (List Char) :=
  scanText (rulesOf family) (lines.map String.toList)

theorem family_names_unique :
    (familyNames.flatMap (·.2)).Nodup := by decide

/-- An apostrophe in a comment no longer hides the code below it. -/
theorem apostrophe_in_comment_is_harmless :
    (visible .cLike ["// the node's shape", "String label;"])[1]? =
        some "String label;".toList ∧
      (visible .erlang ["% the node's shape", "label = 1"])[1]? =
        some "label = 1".toList := by decide

/-- Commented-out fields are blank in every comment style reported. -/
theorem commented_field_is_blank :
    visible .cLike ["/* label */"] = [List.replicate 11 ' '] ∧
      visible .erlang ["% label"] = [List.replicate 7 ' '] ∧
      visible .lua ["-- label"] = [List.replicate 8 ' '] ∧
      visible .haskell ["-- label"] = [List.replicate 8 ' '] ∧
      visible .lisp ["; label"] = [List.replicate 7 ' '] := by decide

/-- So are Perl POD, levelled Lua comments and D's nested comments. -/
theorem commented_block_is_blank :
    visible .perl ["=pod", "label", "=cut"] = [4, 5, 4].map (List.replicate · ' ') ∧
      visible .lua ["--[==[ ]]", "label ]==]"] = [9, 10].map (List.replicate · ' ') ∧
      visible .dlang ["/+ /+ +/ label +/"] = [List.replicate 17 ' '] := by decide

/-- A route glob inside a string does not open a block comment. -/
theorem glob_in_string_is_not_a_comment :
    visible .cLike ["get(\"/api/*\")", "label"] =
      ["get(\"/api/*\")".toList, "label".toList] := by decide

/-- Code that only resembles a comment opener is kept. -/
theorem lookalikes_are_code :
    visible .ruby ["@result=begin", "label"] = ["@result=begin".toList, "label".toList] ∧
      visible .php ["#[Column] $label"] = ["#[Column] $label".toList] ∧
      visible .fsharp ["fold (*) label"] = ["fold (*) label".toList] := by decide

/-- Text in a string that spans lines is blank, and the code after it is not,
even when the string contains a comment marker. -/
theorem text_in_carried_string_is_blank :
    visible .lisp ["\"a", "label ; \" x"] = [[' ', ' '], "          x".toList] ∧
      visible .gleam ["\"a", "label // \" x"] = [[' ', ' '], "           x".toList] ∧
      visible .csharp ["@\"a\\", "label\" x"] = [List.replicate 4 ' ', "       x".toList] := by
  decide

/-- Where strings end with their line, a stray quote hides nothing below. -/
theorem stray_quote_is_harmless :
    visible .cLike ["a \"b", "label"] = ["a \"b".toList, "label".toList] ∧
      visible .ocaml ["type 'a t", "label"] = ["type 'a t".toList, "label".toList] ∧
      visible .lisp ["'(a b)", "label"] = ["'(a b)".toList, "label".toList] := by decide

/-! ## Openers that are not openers -/

/-- A quote in an interpolation does not end the string around it, so the
glob after it is text: Kotlin, Swift, C#, Dart, Groovy. -/
theorem nested_quote_keeps_the_string :
    visible .cNested ["\"${x ?: \"y\"}/*\"", "label */"] =
        ["\"${x ?: \"y\"}/*\"".toList, "label */".toList] ∧
      visible .swift ["\"\\(x ?? \"y\")/*\"", "label */"] =
        ["\"\\(x ?? \"y\")/*\"".toList, "label */".toList] ∧
      visible .csharp ["$\"{x ?? \"y\"}/*\"", "label */"] =
        ["$\"{x ?? \"y\"}/*\"".toList, "label */".toList] ∧
      visible .dart ["'${x ?? 'y'}/*'", "label */"] =
        ["'${x ?? 'y'}/*'".toList, "label */".toList] ∧
      visible .groovy ["\"${x ?: \"y\"}/*\"", "label */"] =
        ["\"${x ?: \"y\"}/*\"".toList, "label */".toList] := by decide

/-- A glob opens no comment in a file of `#` comments, nor in an unknown file
when it follows a character. -/
theorem glob_is_not_a_comment :
    visible .hash ["cp dist/* out/", "label", "x */"] =
        ["cp dist/* out/".toList, "label".toList, "x */".toList] ∧
      visible .fallback ["cp dist/* out/", "label", "x */"] =
        ["cp dist/* out/".toList, "label".toList, "x */".toList] ∧
      visible .fallback ["/* a", "label */"] = [4, 8].map (List.replicate · ' ') := by decide

/-- An opener that nothing closes is code. -/
theorem unclosed_opener_is_code :
    visible .cLike ["a /* b", "label"] = ["a /* b".toList, "label".toList] ∧
      visible .cLike ["x = \"\"\"", "label"] = ["x = \"\"\"".toList, "label".toList] ∧
      visible .ruby ["(1<<BITS)", "label"] = ["(1<<BITS)".toList, "label".toList] ∧
      visible .perl ["print $out <<\"Header\"", "label"] =
        ["print $out <<\"Header\"".toList, "label".toList] := by decide

/-- A heredoc tag may be lower case, or any text in quotes. -/
theorem heredoc_tags :
    visible .ruby ["x = <<eos", "label", "eos", "a"] =
        ["x = <<eos".toList, List.replicate 5 ' ', List.replicate 3 ' ', ['a']] ∧
      visible .ruby ["x = <<~'END SQL'", "label", "  END SQL", "a"] =
        ["x = <<~'END SQL'".toList, List.replicate 5 ' ', List.replicate 9 ' ', ['a']] ∧
      visible .perl ["x << \"EOF-A\"", "label", "EOF-A", "a"] =
        ["x << \"EOF-A\"".toList, List.replicate 5 ' ', List.replicate 5 ' ', ['a']] := by decide

/-- Character literals that hold a quote, in Elixir and V. -/
theorem quote_characters_open_nothing :
    visible .elixir ["x = ?\"", "label \""] = ["x = ?\"".toList, "label \"".toList] ∧
      visible .vlang ["x := `\"`", "label \""] = ["x := `\"`".toList, "label \"".toList] := by
  decide

/-- A string inside an Elixir interpolation. -/
theorem elixir_interpolation :
    visible .elixir ["\"Hi #{if x, do: y, else: \"who?\"}\"", "label \""] =
      ["\"Hi ".toList ++ List.replicate 29 ' ', "label \"".toList] := by decide

/-- SQL strings that end in a backslash, and those that escape a quote. -/
theorem sql_backslash :
    visible .sql ["a LIKE 'x' ESCAPE '\\' AND b = 'y'", "label '"] =
        ["a LIKE 'x' ESCAPE '\\' AND b = 'y'".toList, "label '".toList] ∧
      visible .sql ["x = 'it\\'s'", "label '"] = ["x = 'it\\'s'".toList, "label '".toList] := by
  decide

/-! ## Blood's literals -/

/-- Only Blood has these literals, so no other family is read differently. -/
theorem literals_only_in_blood (family : Family) :
    (rulesOf family).literals = true ↔ family = .blood := by
  cases family <;> simp [rulesOf]

/-- A literal of Blood that spans lines is blank, whatever is in it. -/
theorem carried_literal_blank (rules : Rules) (later : List (List Char)) (prev : Option Char)
    (left : Nat) (c : Char) (rest : List Char) :
    step rules later prev (.long left) c rest = (longNext (left - 1), ' ') := rfl

/-- An `r"..."` string ends at its first quote, whatever stands before it. -/
theorem raw_string_ends_at_first_quote {prev : Option Char} (hp : endsName prev = false)
    (text after : List Char) (ht : '"' ∉ text) :
    prefixedClose prev 'r' ('"' :: text ++ '"' :: after) = some (text.length + 2, false) := by
  have hclose : lengthBefore ['"'] (text ++ '"' :: after) = some text.length := by
    induction text with
    | nil => simp [lengthBefore]
    | cons c text ih =>
      simp only [List.mem_cons, not_or] at ht
      simp [lengthBefore, ht.1, ih ht.2]
  simp [prefixedClose, hp, hclose]

/-- After a letter the prefix is part of a name: `tr"a\"b"` has an escape. -/
theorem name_before_quote_is_not_a_prefix {prev : Option Char} (h : endsName prev = true)
    (c : Char) (rest : List Char) : prefixedClose prev c rest = none := by
  simp [prefixedClose, h]

/-- Strings that span lines: a last line that ends in `r` opens no raw string, and
an escaped quote does not end the text. -/
theorem string_over_lines :
    visible .blood ["u = \"a", "  -r\"", "x = \"b\""] =
        ["u =   ".toList, List.replicate 5 ' ', "x = \"b\"".toList] ∧
      visible .blood ["u = b\"a", "\\\" ${\" x"] =
        ["u =    ".toList, List.replicate 6 ' ' ++ " x".toList] := by
  decide

/-- Raw strings that end in a backslash: the comment after one is blank, and the
code after one that spans lines is kept. -/
theorem raw_string_ends_in_backslash :
    visible .blood ["r\"\\\" // \"a"] = ["r\"\\\"      ".toList] ∧
      visible .blood ["r\"a", "b // \\\" x"] = [List.replicate 3 ' ', "        x".toList] := by
  decide

/-- A quote or a bracket in a literal inside an expression does not end the
expression, even when the literal spans lines. `b"${"` and `"$${"` start none. -/
theorem literals_in_expressions :
    bloodLiteral none '"' "${f(r\"\\\")}\" x".toList = some (11, false) ∧
      bloodLiteral none '"' "${f(b\"}\")}\" x".toList = some (11, false) ∧
      bloodLiteral none '"' "${f(r#\"\n\"}\"#)}\" x".toList = some (15, false) ∧
      bloodLiteral none 'b' "\"${\", \"}\"".toList = some (4, false) ∧
      bloodLiteral none '"' "$${\", \"}\"".toList = some (4, false) := by
  decide

/-- The text of `r#"""#` is one quote. -/
theorem raw_string_of_one_quote :
    visible .blood ["r#\"\"\"# x", "\"\"\"#"] = ["       x".toList, "\"\"\"#".toList] := by
  decide

end Nasca.Lexical
