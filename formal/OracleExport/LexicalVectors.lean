/-
# Oracle vectors for `Lexical.lean`

* `familyOf` on every listed extension plus unlisted ones and none.
* `scanText` on every family x representative texts: apostrophes and quotes
  in comments, each comment style, block comments (nested, unclosed, closed
  mid-line), triple-quoted text, character literals, escapes, globs in
  strings, and markers inside strings.
-/
import NascaProofs.Lexical
import OracleExport.Gen

namespace Nasca.Oracle.LexicalVectors

open Lean Nasca.Lexical Nasca.Oracle

def allFamilies : List Family := [
  .cLike, .cNested, .cQuoted, .slashLine, .php, .hash, .ruby, .erlang,
  .haskell, .lua, .sql, .lisp, .ocaml, .fsharp, .markup, .fallback
]

def familyName : Family → String
  | .cLike => "cLike"
  | .cNested => "cNested"
  | .cQuoted => "cQuoted"
  | .slashLine => "slashLine"
  | .php => "php"
  | .hash => "hash"
  | .ruby => "ruby"
  | .erlang => "erlang"
  | .haskell => "haskell"
  | .lua => "lua"
  | .sql => "sql"
  | .lisp => "lisp"
  | .ocaml => "ocaml"
  | .fsharp => "fsharp"
  | .markup => "markup"
  | .fallback => "fallback"

def extensionSamples : List (Option String) :=
  (familyExtensions.flatMap (·.2)).map some ++
    [none, some "", some "xyz", some "JAVA", some "vue"]

def textSamples : List (List String) := [
  [],
  [""],
  ["// the node's shape", "class Node {", "    String label;", "}"],
  ["// a 5\" label", "label"],
  ["% the node's shape", "label = 1"],
  ["# the node's shape", "label = 1"],
  ["-- the node's shape", "label = 1"],
  ["; the node's shape", "(def label 1)"],
  ["/* String label; */ int id;", "int next;"],
  ["a /* one /* two */ label */ b"],
  ["a /* one", "label", "two */ b", "c"],
  ["a /*/ label */ b"],
  ["/* label"],
  ["{- one {- two -} label -} b"],
  ["(* one (* two *) label *) b"],
  ["#| one #| two |# label |# b"],
  ["--[[ label", "label ]] b", "-- label"],
  ["=begin", "label", "=end", "b"],
  ["<!-- label", "label --> <a href=\"x\">it's</a>"],
  ["x = \"\"\"", "label", "\"\"\" + y", "z"],
  ["x = \"\"\"a \\\"\"\" label\"\"\" y"],
  ["x = '''", "label", "''' y"],
  ["get(\"/api/*\", h)", "label"],
  ["get('/api/*', h)", "label"],
  ["u = \"https://x/y\" + label", "k = \"a#b;c%d--e\""],
  ["c = '\"'; d = '\\''; e = '\\u{1F600}'; f = \"x\""],
  ["f' x' = foldl' /* label */ g'"],
  ["'open /* label */", "b"],
  ["\"open // label", "b"],
  ["s = \"a \\\" // b\" label"],
  ["s = \"tail\\", "label"],
  ["é = \"ü\" // ñ label", "ok"]
]

def linesJson (lines : List (List Char)) : Json :=
  arr (lines.map fun line => toJson (String.ofList line))

def vectors : Vectors := {
  model := "Lexical"
  leanFile := "Lexical"
  notes := [
    encodingNote,
    "familyOf input: null or String (a lower-case file extension); output: Family name.",
    "scanText input: {\"family\": Family name, \"lines\": [String]}; output: [String], one scanned line per input line. The model's Rules are looked up from the family with rulesOf."
  ]
  fns := [
    { lean := "familyOf", rust := "family_of",
      cases := extensionSamples.map fun extension =>
        let input := match extension with
          | none => Json.null
          | some ext => toJson ext
        case input (toJson (familyName (familyOf extension))) },
    { lean := "scanText", rust := "scan_text",
      cases := allFamilies.flatMap fun family =>
        textSamples.map fun lines =>
          case (Json.mkObj [
              ("family", toJson (familyName family)),
              ("lines", arr (lines.map toJson))
            ]) (linesJson (scanText (rulesOf family) (lines.map String.toList))) }
  ]
}

end Nasca.Oracle.LexicalVectors
