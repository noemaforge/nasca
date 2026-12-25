/-
# Comment and string rules for files without a dedicated lexer

Models `src/core/lexical.rs`, the pure scanner the citation gate uses for
every cited file that is not Rust, JavaScript/TypeScript, Go or Python
(issue #184). Before it existed those files were read as Python, so an
apostrophe in a `//` comment opened a string that never closed (correct
citations were refused) and `/* */`, `%`, `--` and `;` comments were left in
as code (commented-out fields were accepted).

* `familyOf` picks a language family from the file extension and `rulesOf`
  gives its comment and quote rules.
* `scanLine` blanks comments, triple-quoted text and strings that span lines,
  and returns the state carried into the next line.
* A quoted string that closes on its line is kept. One that does not close is
  carried only where the language allows it (`Rules.spans`); elsewhere the
  quote is an ordinary character, so a stray one never affects a later line.
* A line-comment marker inside a kept string blanks the rest of the line. That
  over-strips (`"https://x"`), which is the gate's documented fail-closed
  direction. The state is still tracked to the end of the line.
* Ruby `=begin` and Perl POD are whole lines, recognised only at the start of
  a line; so are the bodies of heredocs.

## Abstractions

* A line is a `List Char` without its newline; a text is a list of lines.
* `Rules` holds the markers as character lists. Marker lists are fixed data.
* An open block comment carries its own closer. The Rust stores the level of a
  Lua long bracket instead of building the closer.

## Boundary

Not modelled here: reading files, choosing the cited lines, trimming, masking
the string literals that remain, and anchor matching. Quoting that a family's
rules do not describe can still be misread: regular expression literals, Ruby
and Perl quote operators, C++ raw strings, and strings that span lines in the
families where `Rules.spans` is empty.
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
  /-- `<<~TAG`, `<<-TAG`, and `<<TAG` when the tag starts with a capital. -/
  | shell
  deriving DecidableEq, Repr

structure Rules where
  lineMarkers : List (List Char)
  blocks : List BlockRule
  single : QuoteMode
  /-- Whether `"""` (and `'''` where `'` quotes strings) spans lines. -/
  triple : Bool := false
  /-- Quotes whose strings may span lines, and whether `\` escapes in them. -/
  spans : List (Char × Bool) := []
  /-- Texts that look like a comment opener and are code. -/
  exceptions : List (List Char) := []
  /-- Markers of string text that runs to the end of the line. -/
  lineStrings : List (List Char) := []
  /-- Lua `--[==[ ]==]` comments and `[==[ ]==]` strings. -/
  longBrackets : Bool := false
  /-- `@"..."` strings, which span lines and have no backslash escapes. -/
  verbatim : Bool := false
  /-- Whether a string whose closing quote follows a backslash still closes
  when no other quote does: SQL `'\'`. -/
  rawClose : Bool := false
  /-- Prefix of a character literal without quotes: `$"`, `?"`, `\"`. -/
  charPrefix : Option Char := none
  /-- Elixir `~r/.../`. -/
  sigils : Bool := false
  sections : Sections := .none
  heredocs : Heredocs := .none
  /-- Text outside the program: PHP's `?> ... <?`. A file that contains the
  closer starts in it. -/
  template : Option BlockRule := none
  deriving DecidableEq, Repr

/-- Language families that share comment and quote rules. -/
inductive Family
  | cLike | csharp | dlang | vlang | cNested | cQuoted | dart | zig | gleam | blood | php
  | hash | elixir | r | perl | markdown | ruby | erlang | haskell | lua | sql | lisp | ocaml
  | fsharp | markup | fallback
  deriving DecidableEq, Repr

def slashBlock (nested : Bool) : BlockRule := ⟨['/', '*'], ['*', '/'], nested⟩
def mlBlock : BlockRule := ⟨['(', '*'], ['*', ')'], true⟩
def htmlBlock : BlockRule := ⟨['<', '!', '-', '-'], ['-', '-', '>'], false⟩
def phpTemplate : BlockRule := ⟨['?', '>'], ['<', '?'], false⟩

def rulesOf : Family → Rules
  | .cLike =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock false], single := .character,
      triple := true }
  | .csharp =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock false], single := .character,
      triple := true, verbatim := true }
  | .dlang =>
    { lineMarkers := [['/', '/']],
      blocks := [slashBlock false, ⟨['/', '+'], ['+', '/'], true⟩], single := .character,
      spans := [('"', true), ('`', false)] }
  | .vlang =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock true], single := .string,
      spans := [('"', true)] }
  | .cNested =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock true], single := .character,
      triple := true }
  | .cQuoted =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock false], single := .string,
      triple := true }
  | .dart =>
    { lineMarkers := [['/', '/']], blocks := [slashBlock true], single := .string,
      triple := true }
  | .zig =>
    { lineMarkers := [['/', '/']], blocks := [], single := .character,
      lineStrings := [['\\', '\\']] }
  | .gleam =>
    { lineMarkers := [['/', '/']], blocks := [], single := .character,
      spans := [('"', true)] }
  | .blood =>
    { lineMarkers := [['/', '/']], blocks := [], single := .character, triple := true }
  | .php =>
    { lineMarkers := [['/', '/'], ['#']], blocks := [slashBlock false, phpTemplate],
      single := .string, spans := [('"', true), ('\'', true)], exceptions := [['#', '[']],
      heredocs := .php, template := some phpTemplate }
  | .hash =>
    { lineMarkers := [['#']], blocks := [], single := .string, triple := true }
  | .elixir =>
    { lineMarkers := [['#']], blocks := [], single := .string, triple := true,
      spans := [('"', true)], charPrefix := some '?', sigils := true }
  | .r =>
    { lineMarkers := [['#']], blocks := [], single := .string,
      spans := [('"', true), ('\'', true)] }
  | .perl =>
    { lineMarkers := [['#']], blocks := [], single := .string, sections := .perl,
      heredocs := .shell }
  | .markdown =>
    { lineMarkers := [['#']], blocks := [htmlBlock, ⟨['{', '/', '*'], ['*', '/', '}'], false⟩],
      single := .string, triple := true }
  | .ruby =>
    { lineMarkers := [['#']], blocks := [], single := .string, sections := .ruby,
      heredocs := .shell }
  | .erlang =>
    { lineMarkers := [['%']], blocks := [], single := .string, triple := true,
      spans := [('"', true)], charPrefix := some '$' }
  | .haskell =>
    { lineMarkers := [['-', '-']], blocks := [⟨['{', '-'], ['-', '}'], true⟩],
      single := .character, triple := true }
  | .lua =>
    { lineMarkers := [['-', '-']], blocks := [], single := .string, longBrackets := true }
  | .sql =>
    { lineMarkers := [['-', '-'], ['#', ' ']], blocks := [slashBlock true],
      single := .string, spans := [('\'', true)], rawClose := true }
  | .lisp =>
    { lineMarkers := [[';'], ['#', '_']], blocks := [⟨['#', '|'], ['|', '#'], true⟩],
      single := .none, spans := [('"', true)], charPrefix := some '\\' }
  | .ocaml =>
    { lineMarkers := [], blocks := [mlBlock, ⟨['{', '|'], ['|', '}'], false⟩],
      single := .character, spans := [('"', true)] }
  | .fsharp =>
    { lineMarkers := [['/', '/']], blocks := [mlBlock], single := .character,
      triple := true, spans := [('"', true)], exceptions := [['(', '*', ')']], verbatim := true }
  | .markup =>
    { lineMarkers := [], blocks := [htmlBlock], single := .none }
  | .fallback =>
    { lineMarkers := [['/', '/'], ['#']], blocks := [slashBlock false],
      single := .string, triple := true }

/-- Extensions (lower-case) of each family. Anything else is `fallback`. -/
def familyExtensions : List (Family × List String) := [
  (.cLike, ["java", "c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx"]),
  (.csharp, ["cs"]),
  (.dlang, ["d"]),
  (.vlang, ["v"]),
  (.cNested, ["kt", "kts", "scala", "sc", "swift"]),
  (.cQuoted, ["groovy", "gradle", "proto", "css", "scss", "less", "json", "jsonc", "json5"]),
  (.dart, ["dart"]),
  (.zig, ["zig"]),
  (.gleam, ["gleam"]),
  (.blood, ["blood"]),
  (.php, ["php"]),
  (.hash, ["sh", "bash", "zsh", "yaml", "yml", "toml", "cr", "graphql", "gql", "rst", "txt"]),
  (.elixir, ["ex", "exs"]),
  (.r, ["r"]),
  (.perl, ["pl", "pm"]),
  (.markdown, ["md", "markdown", "mdx"]),
  (.ruby, ["rb", "rake"]),
  (.erlang, ["erl", "hrl"]),
  (.haskell, ["hs", "elm", "purs"]),
  (.lua, ["lua"]),
  (.sql, ["sql"]),
  (.lisp, ["clj", "cljs", "cljc", "edn", "lisp", "el", "scm", "rkt"]),
  (.ocaml, ["ml", "mli"]),
  (.fsharp, ["fs", "fsi", "fsx"]),
  (.markup, ["html", "htm", "xml", "svg"])
]

def familyOf (extension : Option String) : Family :=
  match extension with
  | none => .fallback
  | some ext =>
    match familyExtensions.find? (fun row => row.2.contains ext) with
    | some row => row.1
    | none => .fallback

/-- Scanner state. `skip` counts delimiter characters still to consume. -/
inductive St
  | code
  /-- In a string that closes on this line, `left` characters from here. -/
  | str (left : Nat)
  | line
  /-- In a block comment, inside `depth` enclosing ones. -/
  | block (rule : BlockRule) (depth skip : Nat)
  /-- The tail of a closing delimiter. -/
  | closing (skip : Nat)
  | triple (quote : Char) (skip : Nat)
  /-- In a string that spans lines. -/
  | text (quote : Char) (escapes : Bool) (skip : Nat)
  | section
  | ended
  /-- In the bodies of the heredocs with these tags. -/
  | heredoc (tags : List (List Char))
  deriving DecidableEq, Repr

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

/-- Characters up to and including the first `'` within `fuel` characters. -/
def quoteWithin : Nat → List Char → Option Nat
  | 0, _ => none
  | _, [] => none
  | fuel + 1, c :: rest => if c = '\'' then some 1 else (quoteWithin fuel rest).map (· + 1)

/-- Closing distance of a character literal: one character, or an escape of
at most ten characters after the backslash and its first character. -/
def charClose : List Char → Option Nat
  | '\\' :: _ :: rest => (quoteWithin 10 rest).map (· + 2)
  | c :: '\'' :: _ => if c = '\'' then none else some 2
  | _ => none

/-- Length of the exception at the start of `text`. -/
def exceptionLength (rules : Rules) (text : List Char) : Option Nat :=
  (rules.exceptions.find? (·.isPrefixOf text)).map (·.length)

def hasMarker (rules : Rules) (text : List Char) : Bool :=
  (exceptionLength rules text).isNone && rules.lineMarkers.any (·.isPrefixOf text)

/-- Number of `=` before the second `[` of a Lua long bracket. -/
def bracketLevel : List Char → Option Nat
  | '[' :: _ => some 0
  | '=' :: rest => (bracketLevel rest).map (· + 1)
  | _ => none

def longBracket (level : Nat) : BlockRule :=
  ⟨[], ']' :: List.replicate level '=' ++ [']'], false⟩

/-- The block comment that opens here, and the length of its opener. -/
def opensBlock (rules : Rules) (text : List Char) : Option (BlockRule × Nat) :=
  if rules.longBrackets then
    match text with
    | '-' :: '-' :: '[' :: rest => (bracketLevel rest).map fun n => (longBracket n, n + 4)
    | '[' :: rest => (bracketLevel rest).map fun n => (longBracket n, n + 2)
    | _ => none
  else if (exceptionLength rules text).isSome then none
  else (rules.blocks.find? (·.opener.isPrefixOf text)).map fun rule => (rule, rule.opener.length)

def opensTriple (rules : Rules) (text : List Char) : Bool :=
  rules.triple &&
    (['"', '"', '"'].isPrefixOf text ||
      (rules.single == .string && ['\'', '\'', '\''].isPrefixOf text))

/-- The prefix length and body of a verbatim string. -/
def verbatimBody (rules : Rules) (text : List Char) : Option (Nat × List Char) :=
  if rules.verbatim then
    match text with
    | '@' :: '"' :: rest => some (2, rest)
    | '@' :: '$' :: '"' :: rest => some (3, rest)
    | _ => none
  else none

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

def sigilCloser : Char → Option Char
  | '/' => some '/' | '|' => some '|' | '(' => some ')'
  | '[' => some ']' | '{' => some '}' | '<' => some '>'
  | _ => none

/-- Characters of a sigil after its `~`: letters, then a delimited body. -/
def sigilBody (named : Bool) : List Char → Option Nat
  | [] => none
  | c :: rest =>
    if c.isAlpha then (sigilBody true rest).map (· + 1)
    else if named then
      (sigilCloser c).bind fun closer => (stringClose closer rest).map (· + 1)
    else none

def opensSigil (rules : Rules) (c : Char) (rest : List Char) : Option Nat :=
  if rules.sigils && c == '~' then sigilBody false rest else none

/-- Distance to the closing quote when `c` opens a string on this line. -/
def opensString (rules : Rules) (c : Char) (rest : List Char) : Option Nat :=
  if c = '"' then stringClose '"' rest
  else if c = '\'' then
    match rules.single with
    | .string =>
      match stringClose '\'' rest with
      | some left => some left
      | none => if rules.rawClose then plainClose '\'' rest else none
    | .character => charClose rest
    | .none => none
  else none

/-- The first of the literals that close on this line. -/
def opensLiteral (rules : Rules) (c : Char) (rest : List Char) : Option Nat :=
  match charLiteral rules c rest with
  | some left => some left
  | none =>
    match opensSigil rules c rest with
    | some left => some left
    | none => opensString rules c rest

/-- Tail of a delimiter of which `skip` characters remain. -/
def tail : Nat → St
  | 0 => .code
  | skip + 1 => .closing (skip + 1)

/-- State after a string character when `left` characters remain. -/
def strNext : Nat → St
  | 0 => .code
  | left + 1 => .str (left + 1)

/-- A character of code: the next state and the character emitted. -/
def stepCode (rules : Rules) (c : Char) (rest : List Char) : St × Char :=
  match opensBlock rules (c :: rest) with
  | some (rule, len) => (.block rule 0 (len - 1), ' ')
  | none =>
    if hasMarker rules (c :: rest) || rules.lineStrings.any (·.isPrefixOf (c :: rest)) then
      (.line, ' ')
    else match verbatimBody rules (c :: rest) with
      | some (len, body) =>
        match verbatimClose body with
        | some left => (strNext (len - 1 + left), c)
        | none => (.text '"' false (len - 1), ' ')
      | none =>
        if opensTriple rules (c :: rest) then (.triple c 2, ' ')
        else match opensLiteral rules c rest with
          | some left => (strNext left, c)
          | none =>
            match rules.spans.lookup c with
            | some escapes => (.text c escapes 0, ' ')
            | none => (.code, c)

/-- A character of a block comment. -/
def stepBlock (rules : Rules) (rule : BlockRule) (depth : Nat) (text : List Char) : St :=
  match exceptionLength rules text with
  | some len => .block rule depth (len - 1)
  | none =>
    if rule.closer.isPrefixOf text then
      match depth with
      | 0 => tail (rule.closer.length - 1)
      | depth + 1 => .block rule depth (rule.closer.length - 1)
    else if rule.nested && rule.opener.isPrefixOf text then
      .block rule (depth + 1) (rule.opener.length - 1)
    else .block rule depth 0

/-- A character of a string that spans lines. A doubled quote is text: that is
how SQL and verbatim strings write one, and elsewhere it is not valid code. -/
def stepText (quote : Char) (escapes : Bool) (c : Char) (rest : List Char) : St :=
  if escapes && c == '\\' then .text quote escapes 1
  else if c = quote then
    if [quote].isPrefixOf rest then .text quote escapes 1 else .code
  else .text quote escapes 0

/-- One character: the next state and the character emitted (blank for
comments, triple-quoted text and strings that span lines). -/
def step (rules : Rules) (st : St) (c : Char) (rest : List Char) : St × Char :=
  match st with
  | .code => stepCode rules c rest
  | .str left => (strNext (left - 1), c)
  | .line => (.line, ' ')
  | .closing skip => (tail (skip - 1), ' ')
  | .block rule depth (skip + 1) => (.block rule depth skip, ' ')
  | .block rule depth 0 => (stepBlock rules rule depth (c :: rest), ' ')
  | .triple quote (skip + 1) => (.triple quote skip, ' ')
  | .triple quote 0 =>
    if c = '\\' then (.triple quote 1, ' ')
    else if [quote, quote, quote].isPrefixOf (c :: rest) then (tail 2, ' ')
    else (.triple quote 0, ' ')
  | .text quote escapes (skip + 1) => (.text quote escapes skip, ' ')
  | .text quote escapes 0 => (stepText quote escapes c rest, ' ')
  | .section => (.section, ' ')
  | .ended => (.ended, ' ')
  | .heredoc tags => (.heredoc tags, ' ')

/-- Whether a line-comment marker inside a kept string blanks what follows. -/
def cuts (rules : Rules) (st : St) (text : List Char) : Bool :=
  match st with
  | .str _ => hasMarker rules text
  | _ => false

/-! ### Whole lines -/

def isBlank (c : Char) : Bool := c == ' ' || c == '\t' || c == '\r'
def isName (c : Char) : Bool := c.isAlphanum || c == '_'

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

/-- The name at the start of a heredoc tag, after an optional quote. -/
def tagName (text : List Char) : Option (List Char) :=
  let text := match text with
    | '"' :: rest => rest
    | '\'' :: rest => rest
    | _ => text
  let name := text.takeWhile isName
  if name.head?.any (!·.isDigit) then some name else none

/-- The tag of a heredoc that starts at `text`. -/
def heredocTag : Heredocs → List Char → Option (List Char)
  | .php, '<' :: '<' :: '<' :: rest => tagName (rest.dropWhile isBlank)
  | .shell, '<' :: '<' :: '~' :: rest => tagName rest
  | .shell, '<' :: '<' :: '-' :: rest => tagName rest
  | .shell, '<' :: '<' :: rest => (tagName rest).filter (·.head?.any (·.isUpper))
  | _, _ => none

def closesHeredoc (heredocs : Heredocs) (tag line : List Char) : Bool :=
  let line := line.dropWhile isBlank
  match heredocs with
  | .php => startsLine tag isName line
  | _ => tag.isPrefixOf line && (line.drop tag.length).all isBlank

/-- Tags of the heredocs a line opens. -/
def tagsFrom (rules : Rules) : St → List Char → List (List Char)
  | _, [] => []
  | st, c :: rest =>
    (match st with
      | .code => (heredocTag rules.heredocs (c :: rest)).toList
      | _ => []) ++ tagsFrom rules (step rules st c rest).1 rest

/-- The state after a line that is blank as a whole; `none` for a line that is
read character by character. -/
def wholeLine (rules : Rules) (st : St) (line : List Char) : Option St :=
  match st with
  | .ended => some .ended
  | .section => some (if closesSection rules.sections line then .code else .section)
  | .heredoc [] => some .code
  | .heredoc (tag :: more) =>
    some (if closesHeredoc rules.heredocs tag line then
      (if more.isEmpty then .code else .heredoc more) else .heredoc (tag :: more))
  | .code =>
    if opensSection rules.sections line then some .section
    else if endsCode rules.sections line then some .ended
    else none
  | _ => none

/-- The state entering the next line, given the tags of the heredocs that
start there. Kept strings and line comments end with their line. -/
def carry (tags : List (List Char)) : St → St
  | .block rule depth _ => .block rule depth 0
  | .triple quote _ => .triple quote 0
  | .text quote escapes _ => .text quote escapes 0
  | .section => .section
  | .ended => .ended
  | .heredoc tags => .heredoc tags
  | _ => if tags.isEmpty then .code else .heredoc tags

/-- `cut` blanks the characters without changing how they are read. -/
def scanFrom (rules : Rules) : St → (cut : Bool) → List Char → List Char × St
  | st, _, [] => ([], st)
  | st, cut, c :: rest =>
    let next := step rules st c rest
    let cut := cut || cuts rules st (c :: rest)
    let tail := scanFrom rules next.1 cut rest
    ((if cut then ' ' else next.2) :: tail.1, tail.2)

def scanLine (rules : Rules) (st : St) (line : List Char) : List Char × St :=
  match wholeLine rules st line with
  | some next => (List.replicate line.length ' ', next)
  | none =>
    let result := scanFrom rules st false line
    (result.1, carry (tagsFrom rules st line) result.2)

def scanLines (rules : Rules) : St → List (List Char) → List (List Char)
  | _, [] => []
  | st, line :: rest =>
    let result := scanLine rules st line
    result.1 :: scanLines rules result.2 rest

def contains (word : List Char) : List Char → Bool
  | [] => false
  | c :: rest => word.isPrefixOf (c :: rest) || contains word rest

/-- The state at the top of a file. -/
def startState (rules : Rules) (lines : List (List Char)) : St :=
  match rules.template with
  | some rule => if lines.any (contains rule.closer) then .block rule 0 0 else .code
  | none => .code

/-- Blank the comments, triple-quoted text and strings that span lines of a
whole file. -/
def scanText (rules : Rules) (lines : List (List Char)) : List (List Char) :=
  scanLines rules (startState rules lines) lines

/-! ## Shape: positions are kept and nothing is invented -/

theorem step_char (rules : Rules) (st : St) (c : Char) (rest : List Char) :
    (step rules st c rest).2 = c ∨ (step rules st c rest).2 = ' ' := by
  unfold step stepCode
  repeat' split
  all_goals simp

theorem scanFrom_length (rules : Rules) (st : St) (cut : Bool) (line : List Char) :
    (scanFrom rules st cut line).1.length = line.length := by
  induction line generalizing st cut with
  | nil => rfl
  | cons c rest ih => simp [scanFrom, ih]

/-- Columns are preserved: a scanned line is as long as the original. -/
theorem scanLine_length (rules : Rules) (st : St) (line : List Char) :
    (scanLine rules st line).1.length = line.length := by
  unfold scanLine
  split
  · simp
  · exact scanFrom_length rules st false line

/-- Line numbers are preserved. -/
theorem scanLines_length (rules : Rules) (st : St) (lines : List (List Char)) :
    (scanLines rules st lines).length = lines.length := by
  induction lines generalizing st with
  | nil => rfl
  | cons line rest ih => simp [scanLines, ih]

/-- No fabrication: every emitted character is the original or a blank. -/
theorem scanFrom_only_blanks (rules : Rules) (st : St) (cut : Bool) (line : List Char) (i : Nat) :
    (scanFrom rules st cut line).1[i]? = line[i]? ∨
      (scanFrom rules st cut line).1[i]? = some ' ' := by
  induction line generalizing st cut i with
  | nil => simp [scanFrom]
  | cons c rest ih =>
    cases i with
    | zero =>
      simp only [scanFrom, List.getElem?_cons_zero]
      split
      · exact .inr rfl
      · rcases step_char rules st c rest with h | h <;> simp [h]
    | succ i => simpa [scanFrom] using ih (step rules st c rest).1 _ i

/-! ## Which quotes cross a line -/

/-- A string opened by `quote` may continue on the next line. -/
def Spans (rules : Rules) (quote : Char) (escapes : Bool) : Prop :=
  rules.spans.lookup quote = some escapes ∨
    (rules.verbatim = true ∧ quote = '"' ∧ escapes = false)

/-- Every string of the family ends with its line. -/
def SingleLine (rules : Rules) : Prop := rules.spans = [] ∧ rules.verbatim = false

theorem strNext_ne_text (left : Nat) (quote : Char) (escapes : Bool) (skip : Nat) :
    strNext left ≠ .text quote escapes skip := by cases left <;> simp [strNext]

theorem tail_ne_text (left : Nat) (quote : Char) (escapes : Bool) (skip : Nat) :
    tail left ≠ .text quote escapes skip := by cases left <;> simp [tail]

/-- A character enters a string that spans lines only through a quote the
family allows to span, or from inside that string. -/
theorem step_text_origin {rules : Rules} {st : St} {c : Char} {rest : List Char} {quote : Char}
    {escapes : Bool} {skip : Nat}
    (h : (step rules st c rest).1 = .text quote escapes skip) :
    Spans rules quote escapes ∨ ∃ before, st = .text quote escapes before := by
  cases st with
  | code =>
    left
    simp only [step, stepCode] at h
    repeat' split at h
    all_goals first
      | exact absurd h (strNext_ne_text _ _ _ _)
      | simp at h
    · next hbody _ _ =>
      obtain ⟨rfl, rfl, _⟩ := h
      refine .inr ⟨?_, rfl, rfl⟩
      cases hv : rules.verbatim with
      | true => rfl
      | false => simp [verbatimBody, hv] at hbody
    · next hspan =>
      obtain ⟨rfl, rfl, _⟩ := h
      exact .inl hspan
  | str left => exact absurd h (strNext_ne_text _ _ _ _)
  | closing left => exact absurd h (tail_ne_text _ _ _ _)
  | block rule depth left =>
    cases left with
    | succ left => simp [step] at h
    | zero =>
      simp only [step, stepBlock] at h
      repeat' split at h
      all_goals first
        | exact absurd h (tail_ne_text _ _ _ _)
        | simp at h
  | triple q left =>
    cases left with
    | succ left => simp [step] at h
    | zero =>
      simp only [step] at h
      split at h
      · simp at h
      · split at h
        · exact absurd h (tail_ne_text 2 _ _ _)
        · simp at h
  | text q e left =>
    right
    cases left with
    | succ left => simp only [step, St.text.injEq] at h; exact ⟨_, by rw [h.1, h.2.1]⟩
    | zero =>
      simp only [step, stepText] at h
      repeat' split at h
      all_goals first
        | (simp only [St.text.injEq] at h; exact ⟨_, by rw [h.1, h.2.1]⟩)
        | simp at h
  | _ => simp [step] at h

theorem scanFrom_text_origin {rules : Rules} (line : List Char) :
    ∀ {st : St} {cut : Bool} {quote : Char} {escapes : Bool} {skip : Nat},
      (scanFrom rules st cut line).2 = .text quote escapes skip →
        Spans rules quote escapes ∨ ∃ before, st = .text quote escapes before := by
  induction line with
  | nil => intro st cut quote escapes skip h; exact .inr ⟨skip, h⟩
  | cons c rest ih =>
    intro st cut quote escapes skip h
    rcases ih h with h | ⟨before, h⟩
    · exact .inl h
    · exact step_text_origin h

theorem wholeLine_inline {rules : Rules} {st next : St} {line : List Char}
    (h : wholeLine rules st line = some next) :
    next = .code ∨ next = .section ∨ next = .ended ∨ ∃ tags, next = .heredoc tags := by
  unfold wholeLine at h
  repeat' split at h
  all_goals simp_all
  all_goals subst h
  all_goals repeat' split
  all_goals simp

/-- A string is carried to the next line only when its quote may span lines,
or when the line began inside it. -/
theorem carried_string_origin {rules : Rules} {st : St} {line : List Char} {quote : Char}
    {escapes : Bool} {skip : Nat} (h : (scanLine rules st line).2 = .text quote escapes skip) :
    Spans rules quote escapes ∨ ∃ before, st = .text quote escapes before := by
  unfold scanLine at h
  split at h
  · next hwhole => rcases wholeLine_inline hwhole with e | e | e | ⟨_, e⟩ <;> simp [e] at h
  · simp only at h
    generalize hr : (scanFrom rules st false line).2 = result at h
    cases result with
    | text q e s =>
      simp only [carry, St.text.injEq] at h
      obtain ⟨rfl, rfl, _⟩ := h
      exact scanFrom_text_origin line hr
    | _ => simp only [carry] at h; first | (split at h <;> simp at h) | simp at h

/-- Issue #184, refused citations: in every family, a line comment and a
string that was kept as code end with their line. -/
theorem kept_string_ends_with_line (rules : Rules) (st : St) (line : List Char) :
    (∀ left, (scanLine rules st line).2 ≠ .str left) ∧
      (scanLine rules st line).2 ≠ .line := by
  unfold scanLine
  split
  · next hwhole => rcases wholeLine_inline hwhole with e | e | e | ⟨_, e⟩ <;> simp [e]
  · simp only
    generalize (scanFrom rules st false line).2 = result
    cases result <;> simp only [carry] <;> first | (split <;> simp) | simp

/-- In a family whose strings end with their line, no quote on a line that
does not begin inside a string changes how the next line is read. -/
theorem quote_never_crosses_line {rules : Rules} (h : SingleLine rules) {st : St}
    (hst : ∀ quote escapes skip, st ≠ .text quote escapes skip) (line : List Char) :
    ∀ quote escapes skip, (scanLine rules st line).2 ≠ .text quote escapes skip := by
  intro quote escapes skip htext
  rcases carried_string_origin htext with h' | ⟨before, h'⟩
  · rcases h' with h' | ⟨h', _⟩
    · simp [h.1] at h'
    · simp [h.2] at h'
  · exact hst _ _ _ h'

/-- The families that keep the single-line rule. -/
theorem single_line_families (family : Family) :
    SingleLine (rulesOf family) ↔ family ∈ [.cLike, .cNested, .cQuoted, .dart, .zig, .blood,
      .hash, .perl, .markdown, .ruby, .haskell, .lua, .markup, .fallback] := by
  cases family <;> simp [SingleLine, rulesOf]

/-- An apostrophe opens a string that spans lines only in PHP, R and SQL. -/
theorem apostrophe_spans_only_in (family : Family) (escapes : Bool)
    (h : Spans (rulesOf family) '\'' escapes) : family ∈ [.php, .r, .sql] := by
  cases family <;> simp_all [Spans, rulesOf, List.lookup]

/-- Nothing in a string that spans lines is read by the family's other rules:
a comment marker there is text. -/
theorem carried_string_ignores_rules (rules other : Rules) (quote : Char) (escapes : Bool)
    (skip : Nat) (c : Char) (rest : List Char) :
    step rules (.text quote escapes skip) c rest = step other (.text quote escapes skip) c rest := by
  cases skip <;> rfl

/-- A string that spans lines ends only at its own quote. -/
theorem carried_string_ends_at_quote {rules : Rules} {quote : Char} {escapes : Bool} {skip : Nat}
    {c : Char} {rest : List Char}
    (h : (step rules (.text quote escapes skip) c rest).1 = .code) : c = quote := by
  cases skip with
  | succ skip => simp [step] at h
  | zero =>
    simp only [step, stepText] at h
    repeat' split at h
    all_goals simp_all

/-! ## Families where every line stands alone -/

/-- Families with no construct that reaches the next line. -/
structure LineLocal (rules : Rules) : Prop where
  blocks : rules.blocks = []
  longBrackets : rules.longBrackets = false
  triple : rules.triple = false
  spans : rules.spans = []
  verbatim : rules.verbatim = false
  sections : rules.sections = .none
  heredocs : rules.heredocs = .none
  template : rules.template = none

/-- States a line-local family can be in. -/
def Local : St → Prop
  | .code | .str _ | .line => True
  | _ => False

theorem strNext_local (left : Nat) : Local (strNext left) := by
  cases left <;> simp [strNext, Local]

theorem step_local {rules : Rules} (h : LineLocal rules) {st : St} (hst : Local st)
    (c : Char) (rest : List Char) : Local (step rules st c rest).1 := by
  cases st with
  | code =>
    have hb : opensBlock rules (c :: rest) = none := by
      simp [opensBlock, h.longBrackets, h.blocks]
    have hv : verbatimBody rules (c :: rest) = none := by simp [verbatimBody, h.verbatim]
    have ht : opensTriple rules (c :: rest) = false := by simp [opensTriple, h.triple]
    simp only [step, stepCode, hb, hv, ht, h.spans, List.lookup_nil]
    repeat' split
    all_goals first
      | exact strNext_local _
      | trivial
      | contradiction
  | str left => exact strNext_local _
  | line => trivial
  | _ => exact hst.elim

theorem scanFrom_local {rules : Rules} (h : LineLocal rules) (line : List Char) :
    ∀ {st : St}, Local st → ∀ cut, Local (scanFrom rules st cut line).2 := by
  induction line with
  | nil => intro st hst cut; exact hst
  | cons c rest ih => intro st hst cut; exact ih (step_local h hst c rest) _

theorem tagsFrom_nil {rules : Rules} (h : rules.heredocs = .none) (line : List Char) :
    ∀ st, tagsFrom rules st line = [] := by
  induction line with
  | nil => intro st; rfl
  | cons c rest ih => intro st; cases st <;> simp [tagsFrom, h, heredocTag, ih]

theorem carry_local {st : St} (hst : Local st) : carry [] st = .code := by
  cases st <;> first | rfl | exact hst.elim

theorem scanLine_local {rules : Rules} (h : LineLocal rules) (line : List Char) :
    (scanLine rules .code line).2 = .code := by
  simp only [scanLine, wholeLine, h.sections, opensSection, endsCode, Bool.false_eq_true,
    ite_false, tagsFrom_nil h.heredocs]
  exact carry_local (scanFrom_local h line (st := .code) trivial false)

/-- In a line-local family every line is scanned on its own: no earlier line
can change how a cited line is read. -/
theorem lines_independent {rules : Rules} (h : LineLocal rules) (lines : List (List Char)) :
    scanText rules lines = lines.map (fun line => (scanLine rules .code line).1) := by
  have hstart : startState rules lines = .code := by simp [startState, h.template]
  unfold scanText
  rw [hstart]
  clear hstart
  induction lines with
  | nil => rfl
  | cons line rest ih => simp [scanLines, scanLine_local h, ih]

/-- Zig is line-local. Gleam and Blood are not: their strings span lines. -/
theorem zig_is_line_local : LineLocal (rulesOf .zig) :=
  ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩

theorem gleam_and_blood_are_not_line_local :
    ¬LineLocal (rulesOf .gleam) ∧ ¬LineLocal (rulesOf .blood) :=
  ⟨fun h => by simpa [rulesOf] using h.spans, fun h => by simpa [rulesOf] using h.triple⟩

/-! ## Commented text never survives -/

/-- Inside a line comment everything is blank. -/
theorem line_comment_blank (rules : Rules) (cut : Bool) (line : List Char) :
    scanFrom rules .line cut line = (List.replicate line.length ' ', .line) := by
  induction line generalizing cut with
  | nil => rfl
  | cons c rest ih => simp [scanFrom, step, ih, List.replicate_succ]

/-- Once the line is cut everything is blank, whatever is read. -/
theorem cut_blank (rules : Rules) (st : St) (line : List Char) :
    (scanFrom rules st true line).1 = List.replicate line.length ' ' := by
  induction line generalizing st with
  | nil => rfl
  | cons c rest ih => simp [scanFrom, ih, List.replicate_succ]

/-- From a line-comment marker to the end of the line everything is blank,
in code and also inside a kept string (fail closed). The marker must not
be the start of a block comment, which has its own rule. -/
theorem marker_blanks_rest (rules : Rules) (st : St) (hst : st = .code ∨ ∃ left, st = .str left)
    (cut : Bool) (c : Char) (rest : List Char) (hm : hasMarker rules (c :: rest) = true)
    (hb : opensBlock rules (c :: rest) = none) :
    (scanFrom rules st cut (c :: rest)).1 = List.replicate (rest.length + 1) ' ' := by
  rcases hst with rfl | ⟨left, rfl⟩
  · simp [scanFrom, step, stepCode, hm, hb, line_comment_blank, List.replicate_succ]
  · simp [scanFrom, cuts, hm, cut_blank, List.replicate_succ]

/-- An open block comment emits only blanks for as long as it stays open. -/
theorem block_step_blank (rules : Rules) (rule : BlockRule) (depth skip : Nat) (c : Char)
    (rest : List Char) : (step rules (.block rule depth skip) c rest).2 = ' ' := by
  cases skip <;> rfl

/-- Triple-quoted text emits only blanks. -/
theorem triple_step_blank (rules : Rules) (quote : Char) (skip : Nat) (c : Char)
    (rest : List Char) : (step rules (.triple quote skip) c rest).2 = ' ' := by
  unfold step
  repeat' split
  all_goals simp_all

/-- Issue #184, strings that span lines: such a string emits only blanks. -/
theorem carried_string_blank (rules : Rules) (quote : Char) (escapes : Bool) (skip : Nat)
    (c : Char) (rest : List Char) : (step rules (.text quote escapes skip) c rest).2 = ' ' := by
  cases skip <;> rfl

/-- A line that is part of a Ruby or Perl section, of a heredoc, or of the
data after the program is blank. -/
theorem whole_line_blank {rules : Rules} {st next : St} {line : List Char}
    (h : wholeLine rules st line = some next) :
    (scanLine rules st line).1 = List.replicate line.length ' ' := by
  simp [scanLine, h]

/-- States inside a line. -/
def Inline : St → Prop
  | .section | .ended | .heredoc _ => False
  | _ => True

theorem strNext_inline (left : Nat) : Inline (strNext left) := by
  cases left <;> simp [strNext, Inline]

theorem tail_inline (left : Nat) : Inline (tail left) := by
  cases left <;> simp [tail, Inline]

theorem step_inline {rules : Rules} {st : St} (hst : Inline st) (c : Char) (rest : List Char) :
    Inline (step rules st c rest).1 := by
  cases st with
  | code =>
    simp only [step, stepCode]
    repeat' split
    all_goals first
      | exact strNext_inline _
      | trivial
  | str left => exact strNext_inline _
  | closing left => exact tail_inline _
  | block rule depth left =>
    cases left with
    | succ left => trivial
    | zero =>
      simp only [step, stepBlock]
      repeat' split
      all_goals first
        | exact tail_inline _
        | trivial
  | triple q left =>
    unfold step
    repeat' split
    all_goals first
      | exact tail_inline _
      | trivial
  | text q e left =>
    cases left with
    | succ left => trivial
    | zero =>
      simp only [step, stepText]
      repeat' split
      all_goals trivial
  | line => trivial
  | _ => exact hst.elim

theorem scanFrom_inline {rules : Rules} (line : List Char) :
    ∀ {st : St}, Inline st → ∀ cut, Inline (scanFrom rules st cut line).2 := by
  induction line with
  | nil => intro st hst cut; exact hst
  | cons c rest ih => intro st hst cut; exact ih (step_inline hst c rest) _

/-- Ruby `=begin` and Perl POD open only at the start of a line: `x=begin`
never hides the lines below it. -/
theorem section_opens_at_line_start {rules : Rules} {line : List Char}
    (h : (scanLine rules .code line).2 = .section) :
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
    · have hinline := scanFrom_inline (rules := rules) line (st := .code) trivial false
      simp only at h
      generalize (scanFrom rules .code false line).2 = result at h hinline
      cases result <;> simp only [carry] at h <;>
        first | exact hinline.elim | (split at h <;> simp at h) | simp at h

/-! ## Families -/

theorem no_extension_is_fallback : familyOf none = .fallback := rfl

/-- No extension is listed under two families, so table order is irrelevant. -/
theorem family_extensions_unique :
    (familyExtensions.flatMap (·.2)).Nodup := by decide

/-! ## The cases reported in issue #184 -/

def visible (family : Family) (lines : List String) : List (List Char) :=
  scanText (rulesOf family) (lines.map String.toList)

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

end Nasca.Lexical
