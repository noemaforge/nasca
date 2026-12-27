/-
# Oracle vectors for `Lexical.lean`

* `familyOf` on every listed name and extension plus unlisted ones and none.
* `scanText` on every family x representative texts: apostrophes and quotes
  in comments, each comment style, block comments (nested, unclosed, closed
  mid-line), triple-quoted text, character literals, escapes, globs in
  strings, markers inside strings, whole-line sections, long brackets,
  strings that span lines, heredocs, text outside PHP tags, interpolation,
  raw strings, and openers that nothing closes.
-/
import NascaProofs.Lexical
import OracleExport.Gen

namespace Nasca.Oracle.LexicalVectors

open Lean Nasca.Lexical Nasca.Oracle

def allFamilies : List Family := [
  .cLike, .cpp, .csharp, .dlang, .vlang, .cNested, .swift, .cQuoted, .groovy, .dart, .zig,
  .gleam, .blood, .php, .hash, .toml, .powershell, .cmake, .elixir, .r, .perl, .markdown,
  .ruby, .erlang, .haskell, .lua, .sql, .lisp, .elisp, .ocaml, .fsharp, .markup, .fallback
]

def familyName : Family → String
  | .cLike => "cLike"
  | .cpp => "cpp"
  | .csharp => "csharp"
  | .dlang => "dlang"
  | .vlang => "vlang"
  | .cNested => "cNested"
  | .swift => "swift"
  | .cQuoted => "cQuoted"
  | .groovy => "groovy"
  | .dart => "dart"
  | .zig => "zig"
  | .gleam => "gleam"
  | .blood => "blood"
  | .php => "php"
  | .hash => "hash"
  | .toml => "toml"
  | .powershell => "powershell"
  | .cmake => "cmake"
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
  | .elisp => "elisp"
  | .ocaml => "ocaml"
  | .fsharp => "fsharp"
  | .markup => "markup"
  | .fallback => "fallback"

def nameSamples : List (Option String × Option String) :=
  (familyExtensions.flatMap (·.2)).map (fun extension => (some "node", some extension)) ++
    (familyNames.flatMap (·.2)).map (fun stem => (some stem, none)) ++
    [(none, none), (some "", some ""), (some "node", some "xyz"), (some "node", some "JAVA"),
      (some "node", some "vue"), (none, some "java"), (some "node", none),
      (some "makefile", some "java"), (some "cmakelists", some "txt"),
      (some "dockerfile", some "dev"), (some "Makefile", none)]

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
  ["é = \"ü\" // ñ label", "ok"],
  ["x = \"${a ?: \"b\"}/*\" + c", "label */"],
  ["x = \"${m[\"}\"]} ${\"${\"/*\"}\"}\"", "label */"],
  ["x = \"\\(a ?? \"b\")/*\"; y = #\"a\"b/*\"#", "label */"],
  ["x = #\"\"\"", "label \"# \"\"\"", "\"\"\"# + b"],
  ["x = $\"{a ?? \"b\"}/*{{\" + $\"{{\"", "label */"],
  ["x = '${a ?? 'b'}/*'", "label */"],
  ["x = \"Hi #{if a, do: b, else: \"c?\"}\"", "label \""],
  ["x = \"\"\"", "${a ?: \"\"\"b\"\"\"} label", "\"\"\" b"],
  ["x = \"${a", "label \" b", "\" c"],
  ["x = \"${a\" /* label", "label */ b"],
  ["cp dist/* out/", "label", "x */ b"],
  ["RUN rm -rf /tmp/* /var/*", "label", "/* label */ b"],
  ["a /* b", "label"],
  ["a /* /* b */ c", "label"],
  ["a (* (* b *) c", "label"],
  ["a (* \"*)\" label *) b (* '\"' *) c"],
  ["x = \"\"\" a", "label"],
  ["x = \"\"\"\"", "label \"\"\" ", "\"\"\"\" + b"],
  ["x = \"\"\"a\"\"\"\" + b", "label"],
  ["x = R\"id(a)\" label", "label)id\" + b", "R\"(a"],
  ["(1<<BITS) | (2<<bits)", "label"],
  ["out<<\"Header\"", "label"],
  ["x = <<~'END SQL', <<\"END-B\"", "label", " END SQL", "label", "END-B", "b"],
  ["x = <<eos + <<-'sql'", "label", "eos", "label", "  sql", "b"],
  ["print << \"EOF\";", "label", "EOF", "b"],
  ["s/<<WHITES>>/ /; <<\"\"; <<A", "label", "A", "b"],
  ["x = ?\"; y = ?\\\"; z = `\"`; w = `\\``", "label \""],
  ["a LIKE '%\\' ESCAPE '\\' AND b = 'c'", "label '"],
  ["x = 'C:\\temp\\', y = 'it\\'s'", "label '"],
  ["x = '\\\\'; y = 'a\\'", "label '"],
  ["x = ~r/a\"b", "label/ b"],
  ["<# label", "label #> b"],
  ["#[[ label", "label ]] b #[=[ label ]=] c", "[=[label]=]"],
  ["{id|label", "label |id} b {|a|} c"],
  ["\\\\ label /* \"", "b */"],
  ["(setq a ?\\\" b ?\" c)", "label \""],
  ["key: a/*b", "label */", " /* label */ b"],
  ["s := 'SELECT ${a['b']}", "label \" -- it\\'s", "' + b", "label"],
  ["s = \"a", "label ' b", "\" c \"it's\"", "label"],
  ["a(r\"C:\\\", \"m\") // x \"", "label"],
  ["a(r\"one", "label // ${", "two\\\", \"m\") label"],
  ["a(r\"one", "label"],
  ["a(r\"b", "${c\" + \"d}\" label"],
  ["a(tr\"b\\\"", "label\" + c"],
  ["x = \"${b(r\"\\\")}\" + r#\"label\"# } \""],
  ["x = \"${b(r#\"\\\"#)}\" + r#\"label\"# } \""],
  ["x = \"${b(r#\"a\"b\")}\" + r#\"label\"# } \""],
  ["x = \"${br\"\\\"\" + r#\"label\"# } \""],
  ["x = b\"${\" + r#\"label\"# }\""],
  ["u = \"a", "  -r\"", "label = r\"b\" + \"c\""],
  ["u = \"a", "  label\" + b\"c", "\\\"label ${\" + d"],
  ["x = \"a ${b(r#\"c", "label \"} \"#)} d\" + label"],
  ["x = r#\"\"\"# + label", "b\"\"\" + \"c\""],
  ["x = \"$${\" + label + \"$$${b(\"}\")}\""],
  ["x = \"\"\"", " a ${b(\"\"\"", " \"\"\" + '}' )} \"\"\"\"", "label"],
  ["x = \"a ${ '\\'' + '\"' + { \"}\" } }", "label\" + c"],
  ["x = \"a ${b(\"", "label \"\"\" c"],
  ["x = r##\"a\"#", "label\"## + \"b\""],
  ["x = tr\"a ${", "b(\"label\")", "}\" + c"]
]

def linesJson (lines : List (List Char)) : Json :=
  arr (lines.map fun line => toJson (String.ofList line))

def vectors : Vectors := {
  model := "Lexical"
  leanFile := "Lexical"
  notes := [
    encodingNote,
    "familyOf input: {\"stem\": null or String, \"extension\": null or String} (lower-case parts of a file name); output: Family name.",
    "scanText input: {\"family\": Family name, \"lines\": [String]}; output: [String], one scanned line per input line. The model's Rules are looked up from the family with rulesOf."
  ]
  fns := [
    { lean := "familyOf", rust := "family_of",
      cases := nameSamples.map fun (stem, extension) =>
        let part := fun
          | none => Json.null
          | some text => toJson (text : String)
        case (Json.mkObj [("stem", part stem), ("extension", part extension)])
          (toJson (familyName (familyOf stem extension))) },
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
