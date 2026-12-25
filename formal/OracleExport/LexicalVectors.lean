/-
# Oracle vectors for `Lexical.lean`

* `familyOf` on every listed extension plus unlisted ones and none.
* `scanText` on every family x representative texts: apostrophes and quotes
  in comments, each comment style, block comments (nested, unclosed, closed
  mid-line), triple-quoted text, character literals, escapes, globs in
  strings, markers inside strings, whole-line sections, long brackets,
  strings that span lines, heredocs, and text outside PHP tags.
-/
import NascaProofs.Lexical
import OracleExport.Gen

namespace Nasca.Oracle.LexicalVectors

open Lean Nasca.Lexical Nasca.Oracle

def allFamilies : List Family := [
  .cLike, .csharp, .dlang, .vlang, .cNested, .cQuoted, .dart, .zig, .gleam,
  .blood, .php, .hash, .elixir, .r, .perl, .markdown, .ruby, .erlang,
  .haskell, .lua, .sql, .lisp, .ocaml, .fsharp, .markup, .fallback
]

def familyName : Family → String
  | .cLike => "cLike"
  | .csharp => "csharp"
  | .dlang => "dlang"
  | .vlang => "vlang"
  | .cNested => "cNested"
  | .cQuoted => "cQuoted"
  | .dart => "dart"
  | .zig => "zig"
  | .gleam => "gleam"
  | .blood => "blood"
  | .php => "php"
  | .hash => "hash"
  | .elixir => "elixir"
  | .r => "r"
  | .perl => "perl"
  | .markdown => "markdown"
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
  ["@result=begin", "label"],
  ["x=beginning", "label = \"=end\""],
  ["=beginning", "label"],
  ["=begin x", "label", "=endx", "label", "=end x", "b"],
  [" =begin", "label"],
  ["b", "=begin", "label"],
  ["=pod", "label", "=cut", "b"],
  ["=head1 NAME", "", "label", "=cut2", "b"],
  ["b", "=cut x", "label", "=cuts", "label"],
  ["x =pod", "=1", "b"],
  ["b", "__END__", "label"],
  ["b", "__DATA__", "label"],
  ["__END__x", "b"],
  [" __END__", "b"],
  ["--[==[ ]] ]=]", "label", "]==] b"],
  ["s = [==[ ]]", "label", "]==] .. b"],
  ["s = [[label]] .. t[k[1]] .. b", "--[=label"],
  ["/+ one /+ two +/ label +/ b", "/* /+ */ b"],
  ["#_ label", "b"],
  ["# label", "b"],
  ["{/* label */} b"],
  ["fold (*) label", "(* (*) label *) b"],
  ["#[Column] public string $label; # label", "# [label]"],
  ["(defn node \"Returns the", "  label", "  of a node\" [x] x)"],
  ["s = \"see https://x", "label // # -- ; % \" + b", "c"],
  ["s = 'one", "label -- it''s", "' b"],
  ["s = \"a \\\" b\\", "\\\" label\\", "\" + b"],
  ["`label", "label` b"],
  ["@\"C:\\\" + b // label", "@\"a \"\"b\"\"", "label \\\" + b"],
  ["$@\"a", "label", "\" b"],
  ["x = 'C:\\' || b", "label"],
  ["it's", "label", "it's"],
  ["type 'a t = 'b", "label"],
  ["'(a b)", "label"],
  ["\"it's // \" /* label", "label */ b"],
  ["c = ?\" b", "label"],
  ["c = $\" b \\\" d", "label"],
  ["~r/\"#/ b", "label"],
  ["~s(\"a) b ~w", "label"],
  ["\\\\ label \"", "b \"open"],
  ["{|label", "label \"|} b"],
  ["x = <<~SQL, <<-'TWO' + b # <<THREE", "  label", "  SQL", "label", "TWO", "b"],
  ["a <<TAG", "label", " TAG x", "TAG", "b"],
  ["a << b", "a <<b", "class << self", "b"],
  ["$x = <<<HTML", "label's", "  HTML . b;", "b"],
  ["$x = <<<'T'", "label", "T;", "b"],
  ["s = \"<<~SQL <<<SQL\"", "b"],
  ["<p>it's label</p>", "<?php $b; ?> label", "<?= $b ?>"],
  ["<?php", "// b", "$b = '?>';"],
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
