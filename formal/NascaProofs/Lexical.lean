/-
# Comment and string rules for files without a dedicated lexer

Models `src/core/lexical.rs`, the pure scanner the citation gate uses for
every cited file that is not Rust, JavaScript/TypeScript, Go or Python
(issue #184). Before it existed those files were read as Python, so an
apostrophe in a `//` comment opened a string that never closed (correct
citations were refused) and `/* */`, `%`, `--` and `;` comments were left in
as code (commented-out fields were accepted).

* `familyOf` picks a language family from the file extension and `rulesOf`
  gives its comment markers, block comment and quote rules.
* `scanLine` blanks comments and triple-quoted text in one line and returns
  the state carried into the next line. An ordinary quoted string opens only
  when it closes on the same line, so it can never be carried.
* A line-comment marker cuts the line even inside an ordinary string. That
  over-strips (`"https://x"`), which is the gate's documented fail-closed
  direction.

## Abstractions

* A line is a `List Char` without its newline; a text is a list of lines.
* `Rules` holds the markers as character lists. Marker lists are fixed data.

## Boundary

Not modelled here: reading files, choosing the cited lines, trimming, masking
the string literals that remain, and anchor matching. A language whose quotes
do not follow its family's rule (heredocs, sigils, character syntax such as
Erlang's `$"`) can still be misread within one line; block comments and
triple-quoted text are the only things that reach later lines.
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

structure Rules where
  lineMarkers : List (List Char)
  block : Option BlockRule
  triple : Bool
  single : QuoteMode
  deriving DecidableEq, Repr

/-- Language families that share comment and quote rules. -/
inductive Family
  | cLike | cNested | cQuoted | slashLine | php | hash | ruby | erlang
  | haskell | lua | sql | lisp | ocaml | fsharp | markup | fallback
  deriving DecidableEq, Repr

def slashBlock (nested : Bool) : Option BlockRule :=
  some { opener := ['/', '*'], closer := ['*', '/'], nested := nested }

def rulesOf : Family → Rules
  | .cLike => ⟨[['/', '/']], slashBlock false, true, .character⟩
  | .cNested => ⟨[['/', '/']], slashBlock true, true, .character⟩
  | .cQuoted => ⟨[['/', '/']], slashBlock false, true, .string⟩
  | .slashLine => ⟨[['/', '/']], none, false, .character⟩
  | .php => ⟨[['/', '/'], ['#']], slashBlock false, false, .string⟩
  | .hash => ⟨[['#']], none, true, .string⟩
  | .ruby => ⟨[['#']], some ⟨['=', 'b', 'e', 'g', 'i', 'n'], ['=', 'e', 'n', 'd'], false⟩,
      false, .string⟩
  | .erlang => ⟨[['%']], none, true, .string⟩
  | .haskell => ⟨[['-', '-']], some ⟨['{', '-'], ['-', '}'], true⟩, false, .character⟩
  | .lua => ⟨[['-', '-']], some ⟨['-', '-', '[', '['], [']', ']'], false⟩, false, .string⟩
  | .sql => ⟨[['-', '-']], slashBlock false, false, .string⟩
  | .lisp => ⟨[[';']], some ⟨['#', '|'], ['|', '#'], true⟩, false, .none⟩
  | .ocaml => ⟨[], some ⟨['(', '*'], ['*', ')'], true⟩, false, .character⟩
  | .fsharp => ⟨[['/', '/']], some ⟨['(', '*'], ['*', ')'], true⟩, true, .character⟩
  | .markup => ⟨[], some ⟨['<', '!', '-', '-'], ['-', '-', '>'], false⟩, false, .none⟩
  | .fallback => ⟨[['/', '/'], ['#']], slashBlock false, true, .string⟩

/-- Extensions (lower-case) of each family. Anything else is `fallback`. -/
def familyExtensions : List (Family × List String) := [
  (.cLike, ["java", "c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx", "cs", "d", "v"]),
  (.cNested, ["kt", "kts", "scala", "sc", "swift"]),
  (.cQuoted, ["dart", "groovy", "gradle", "proto", "css", "scss", "less",
    "json", "jsonc", "json5"]),
  (.slashLine, ["zig", "gleam", "blood"]),
  (.php, ["php"]),
  (.hash, ["ex", "exs", "sh", "bash", "zsh", "yaml", "yml", "toml", "pl", "pm", "r", "cr",
    "graphql", "gql", "md", "markdown", "mdx", "rst", "txt"]),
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

/-- Scanner state. `str left` counts the characters up to and including the
closing quote; `skip` counts delimiter characters still to consume.
`block 0 skip` is the tail of a closing delimiter. -/
inductive St
  | code
  | str (left : Nat)
  | line
  | block (depth skip : Nat)
  | triple (quote : Char) (skip : Nat)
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

def hasMarker (rules : Rules) (text : List Char) : Bool :=
  rules.lineMarkers.any (·.isPrefixOf text)

def opensBlock (rules : Rules) (text : List Char) : Option Nat :=
  match rules.block with
  | some rule => if rule.opener.isPrefixOf text then some rule.opener.length else none
  | none => none

def opensTriple (rules : Rules) (text : List Char) : Bool :=
  rules.triple &&
    (['"', '"', '"'].isPrefixOf text ||
      (rules.single == .string && ['\'', '\'', '\''].isPrefixOf text))

/-- Distance to the closing quote when `c` opens a string on this line. -/
def opensString (rules : Rules) (c : Char) (rest : List Char) : Option Nat :=
  if c = '"' then stringClose '"' rest
  else if c = '\'' then
    match rules.single with
    | .string => stringClose '\'' rest
    | .character => charClose rest
    | .none => none
  else none

/-- Tail of a delimiter of which `skip` characters remain. -/
def tail : Nat → St
  | 0 => .code
  | skip + 1 => .block 0 (skip + 1)

/-- State after a string character when `left` characters remain. -/
def strNext : Nat → St
  | 0 => .code
  | left + 1 => .str (left + 1)

/-- One character: the next state and the character emitted (blank for
comments and triple-quoted text). -/
def step (rules : Rules) (st : St) (c : Char) (rest : List Char) : St × Char :=
  match st with
  | .code =>
    match opensBlock rules (c :: rest) with
    | some len => (.block 1 (len - 1), ' ')
    | none =>
      if hasMarker rules (c :: rest) then (.line, ' ')
      else if opensTriple rules (c :: rest) then (.triple c 2, ' ')
      else match opensString rules c rest with
        | some left => (strNext left, c)
        | none => (.code, c)
  | .str left =>
    if hasMarker rules (c :: rest) then (.line, ' ')
    else (strNext (left - 1), c)
  | .line => (.line, ' ')
  | .block 0 skip => (tail (skip - 1), ' ')
  | .block depth (skip + 1) => (.block depth skip, ' ')
  | .block (depth + 1) 0 =>
    match rules.block with
    | none => (.code, ' ')
    | some rule =>
      if rule.closer.isPrefixOf (c :: rest) then
        (if depth = 0 then tail (rule.closer.length - 1)
          else .block depth (rule.closer.length - 1), ' ')
      else if rule.nested && rule.opener.isPrefixOf (c :: rest) then
        (.block (depth + 2) (rule.opener.length - 1), ' ')
      else (.block (depth + 1) 0, ' ')
  | .triple quote (skip + 1) => (.triple quote skip, ' ')
  | .triple quote 0 =>
    if c = '\\' then (.triple quote 1, ' ')
    else if [quote, quote, quote].isPrefixOf (c :: rest) then (tail 2, ' ')
    else (.triple quote 0, ' ')

/-- The state entering the next line. Strings and line comments end with
their line; only block comments and triple-quoted text continue. -/
def carry : St → St
  | .code | .str _ | .line => .code
  | .block 0 _ => .code
  | .block (depth + 1) _ => .block (depth + 1) 0
  | .triple quote _ => .triple quote 0

def scanFrom (rules : Rules) : St → List Char → List Char × St
  | st, [] => ([], st)
  | st, c :: rest =>
    let next := step rules st c rest
    let tail := scanFrom rules next.1 rest
    (next.2 :: tail.1, tail.2)

def scanLine (rules : Rules) (st : St) (line : List Char) : List Char × St :=
  let result := scanFrom rules st line
  (result.1, carry result.2)

def scanLines (rules : Rules) : St → List (List Char) → List (List Char)
  | _, [] => []
  | st, line :: rest =>
    let result := scanLine rules st line
    result.1 :: scanLines rules result.2 rest

/-- Blank the comments and triple-quoted text of a whole file. -/
def scanText (rules : Rules) (lines : List (List Char)) : List (List Char) :=
  scanLines rules .code lines

/-! ## Shape: positions are kept and nothing is invented -/

theorem step_char (rules : Rules) (st : St) (c : Char) (rest : List Char) :
    (step rules st c rest).2 = c ∨ (step rules st c rest).2 = ' ' := by
  unfold step
  repeat' split
  all_goals simp

theorem scanFrom_length (rules : Rules) (st : St) (line : List Char) :
    (scanFrom rules st line).1.length = line.length := by
  induction line generalizing st with
  | nil => rfl
  | cons c rest ih => simp [scanFrom, ih]

/-- Columns are preserved: a scanned line is as long as the original. -/
theorem scanLine_length (rules : Rules) (st : St) (line : List Char) :
    (scanLine rules st line).1.length = line.length :=
  scanFrom_length rules st line

/-- Line numbers are preserved. -/
theorem scanLines_length (rules : Rules) (st : St) (lines : List (List Char)) :
    (scanLines rules st lines).length = lines.length := by
  induction lines generalizing st with
  | nil => rfl
  | cons line rest ih => simp [scanLines, ih]

/-- No fabrication: every emitted character is the original or a blank. -/
theorem scanFrom_only_blanks (rules : Rules) (st : St) (line : List Char) (i : Nat) :
    (scanFrom rules st line).1[i]? = line[i]? ∨
      (scanFrom rules st line).1[i]? = some ' ' := by
  induction line generalizing st i with
  | nil => simp [scanFrom]
  | cons c rest ih =>
    cases i with
    | zero =>
      rcases step_char rules st c rest with h | h <;> simp [scanFrom, h]
    | succ i => simpa [scanFrom] using ih (step rules st c rest).1 i

/-! ## Quotes never cross a line -/

/-- Issue #184, refused citations: whatever a line contains, no ordinary
string and no line comment is still open on the next line. -/
theorem quote_never_crosses_line (rules : Rules) (st : St) (line : List Char) :
    (∀ left, (scanLine rules st line).2 ≠ .str left) ∧
      (scanLine rules st line).2 ≠ .line := by
  unfold scanLine carry
  constructor
  · intro left; dsimp only; split <;> simp
  · dsimp only; split <;> simp

/-- Families whose only multi-line construct is absent. -/
def LineLocal (rules : Rules) : Prop := rules.block = none ∧ rules.triple = false

/-- States a line-local family can be in. -/
def Local : St → Prop
  | .code | .str _ | .line => True
  | _ => False

theorem strNext_local (left : Nat) : Local (strNext left) := by
  cases left <;> simp [strNext, Local]

theorem step_local {rules : Rules} (h : LineLocal rules) {st : St} (hst : Local st)
    (c : Char) (rest : List Char) : Local (step rules st c rest).1 := by
  obtain ⟨hb, ht⟩ := h
  cases st with
  | code =>
    simp only [step, opensBlock, hb, opensTriple, ht]
    split
    · trivial
    · simp only [Bool.false_and]
      split
      · contradiction
      · split
        · exact strNext_local _
        · trivial
  | str left =>
    simp only [step]
    split
    · trivial
    · exact strNext_local _
  | line => trivial
  | block => exact hst.elim
  | triple => exact hst.elim

theorem scanFrom_local {rules : Rules} (h : LineLocal rules) {st : St} (hst : Local st)
    (line : List Char) : Local (scanFrom rules st line).2 := by
  induction line generalizing st with
  | nil => exact hst
  | cons c rest ih => exact ih (step_local h hst c rest)

theorem carry_local {st : St} (hst : Local st) : carry st = .code := by
  cases st <;> first | rfl | exact hst.elim

/-- In a line-local family every line is scanned on its own: no earlier line
can change how a cited line is read. -/
theorem lines_independent {rules : Rules} (h : LineLocal rules) (lines : List (List Char)) :
    scanText rules lines = lines.map (fun line => (scanLine rules .code line).1) := by
  unfold scanText
  induction lines with
  | nil => rfl
  | cons line rest ih =>
    have hc : (scanLine rules .code line).2 = .code :=
      carry_local (scanFrom_local h (st := .code) trivial line)
    simp [scanLines, hc, ih]

/-! ## Commented text never survives -/

/-- Inside a line comment everything is blank. -/
theorem line_comment_blank (rules : Rules) (line : List Char) :
    scanFrom rules .line line = (List.replicate line.length ' ', .line) := by
  induction line with
  | nil => rfl
  | cons c rest ih => simp [scanFrom, step, ih, List.replicate_succ]

/-- From a line-comment marker to the end of the line everything is blank,
in code and also inside an ordinary string (fail closed). The marker must not
be the start of a block comment, which has its own rule. -/
theorem marker_blanks_rest (rules : Rules) (st : St) (hst : st = .code ∨ ∃ left, st = .str left)
    (c : Char) (rest : List Char) (hm : hasMarker rules (c :: rest) = true)
    (hb : opensBlock rules (c :: rest) = none) :
    (scanLine rules st (c :: rest)).1 = List.replicate (rest.length + 1) ' ' := by
  rcases hst with rfl | ⟨left, rfl⟩ <;>
    simp [scanLine, scanFrom, step, hm, hb, line_comment_blank, List.replicate_succ]

/-- An open block comment emits only blanks for as long as it stays open. -/
theorem block_step_blank (rules : Rules) (depth skip : Nat) (c : Char) (rest : List Char) :
    (step rules (.block depth skip) c rest).2 = ' ' := by
  unfold step
  repeat' split
  all_goals simp_all

/-- Triple-quoted text emits only blanks. -/
theorem triple_step_blank (rules : Rules) (quote : Char) (skip : Nat) (c : Char)
    (rest : List Char) : (step rules (.triple quote skip) c rest).2 = ' ' := by
  unfold step
  repeat' split
  all_goals simp_all

/-! ## Families -/

theorem no_extension_is_fallback : familyOf none = .fallback := rfl

/-- No extension is listed under two families, so table order is irrelevant. -/
theorem family_extensions_unique :
    (familyExtensions.flatMap (·.2)).Nodup := by decide

/-- Zig, Gleam and Blood have no multi-line construct the scanner tracks. -/
theorem slashLine_is_line_local : LineLocal (rulesOf .slashLine) := ⟨rfl, rfl⟩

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

/-- A route glob inside a string does not open a block comment. -/
theorem glob_in_string_is_not_a_comment :
    visible .cLike ["get(\"/api/*\")", "label"] =
      ["get(\"/api/*\")".toList, "label".toList] := by decide

end Nasca.Lexical
