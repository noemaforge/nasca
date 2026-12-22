/-
# Oracle vectors for `ClaimScan.lean`

* `claimStatus` on both modes x every combination of the four claim facts.
* `summarize` on both modes x representative claim lists (empty, all
  filtered, filtered-but-changed, mixed).
* `symbolScanEligible` on lexer-mode, other-language, prose, data and missing
  extensions x representative cited-extension lists (none, Rust, Java, YAML,
  no extension).
* `firstSymbolHit` on representative scans x cited lists: markdown-only
  occurrence, prose before source, a Java sibling, ineligible-only, no
  occurrence, first of several hits, a YAML sibling of a cited YAML file.
-/
import NascaProofs.ClaimScan
import OracleExport.Gen

namespace Nasca.Oracle.ClaimScanVectors

open Lean Nasca.ClaimScan Nasca.Oracle

def modeName : QueryMode → String
  | .file => "file"
  | .changed => "changed"

def statusName : ClaimStatus → String
  | .filtered => "filtered"
  | .matched => "matched"
  | .notComparable => "notComparable"
  | .direct => "direct"
  | .nearby => "nearby"
  | .unchanged => "unchanged"

def factsJson (claim : ClaimFacts) : Json :=
  Json.mkObj [
    ("passesFilter", toJson claim.passesFilter),
    ("revComparable", toJson claim.revComparable),
    ("direct", toJson claim.direct),
    ("nearby", toJson claim.nearby)
  ]

def summaryJson (s : Summary) : Json :=
  Json.mkObj [
    ("checked", toJson s.checked),
    ("matched", toJson s.matched),
    ("direct", toJson s.direct),
    ("nearby", toJson s.nearby),
    ("notComparable", toJson s.notComparable),
    ("unchanged", toJson s.unchanged),
    ("filtered", toJson s.filtered)
  ]

def optStringJson : Option String → Json
  | none => Json.null
  | some s => toJson s

def entryJson (entry : ScanEntry) : Json :=
  Json.mkObj [
    ("path", toJson entry.path),
    ("extension", optStringJson entry.extension),
    ("symbolInCode", toJson entry.symbolInCode)
  ]

def allFacts : List ClaimFacts :=
  [false, true].flatMap fun passes =>
    [false, true].flatMap fun comparable =>
      [false, true].flatMap fun direct =>
        [false, true].map fun nearby =>
          { passesFilter := passes, revComparable := comparable, direct := direct,
            nearby := nearby }

def fact (passes comparable direct nearby : Bool) : ClaimFacts :=
  { passesFilter := passes, revComparable := comparable, direct := direct, nearby := nearby }

def claimListSamples : List (List ClaimFacts) := [
  [],
  [fact false true true false, fact false true false false],
  [fact true true true false, fact false true true false, fact true true false false],
  [fact true true true false, fact true true false true, fact true false true false,
    fact true true false false, fact false true false true],
  allFacts
]

def extensionSamples : List (Option String) := [
  some "rs", some "js", some "ts", some "go", some "py",
  some "java", some "kt", some "cs", some "rb", some "php", some "c", some "h",
  some "md", some "markdown", some "mdx", some "txt", some "rst", some "adoc", some "json",
  some "yaml", some "yml", some "toml", some "lock", some "csv", some "html", some "svg",
  some "xml", none
]

def citedSamples : List (List (Option String)) := [
  [], [some "rs"], [some "java"], [some "yaml", some "rs"], [none]
]

def scanSamples : List (List ScanEntry) := [
  [],
  [{ path := 1, extension := some "md", symbolInCode := true }],
  [{ path := 1, extension := some "md", symbolInCode := true },
   { path := 2, extension := some "rs", symbolInCode := true }],
  [{ path := 1, extension := some "txt", symbolInCode := true },
   { path := 2, extension := none, symbolInCode := true },
   { path := 3, extension := some "java", symbolInCode := true }],
  [{ path := 1, extension := some "go", symbolInCode := false },
   { path := 2, extension := some "py", symbolInCode := false }],
  [{ path := 1, extension := some "ts", symbolInCode := true },
   { path := 2, extension := some "go", symbolInCode := true }],
  [{ path := 1, extension := some "md", symbolInCode := true },
   { path := 2, extension := some "java", symbolInCode := true }],
  [{ path := 1, extension := some "yaml", symbolInCode := true },
   { path := 2, extension := some "kt", symbolInCode := false }]
]

def vectors : Vectors := {
  model := "ClaimScan"
  leanFile := "ClaimScan"
  notes := [
    encodingNote,
    "ClaimFacts is {\"passesFilter\": Bool, \"revComparable\": Bool, \"direct\": Bool, \"nearby\": Bool}; QueryMode is \"file\"|\"changed\"; ClaimStatus is \"filtered\"|\"matched\"|\"notComparable\"|\"direct\"|\"nearby\"|\"unchanged\".",
    "claimStatus input: {\"mode\": QueryMode, \"claim\": ClaimFacts}; output: ClaimStatus. summarize input: {\"mode\": QueryMode, \"claims\": [ClaimFacts]}; output: Summary with fields checked, matched, direct, nearby, notComparable, unchanged, filtered.",
    "Extensions are lower-case strings or null (no extension). symbolScanEligible input: {\"extension\": null or String, \"cited\": [null or String]}; output: Bool. firstSymbolHit input: {\"cited\": [null or String], \"entries\": [{\"path\": Nat, \"extension\": null or String, \"symbolInCode\": Bool}]}; output: null or Nat."
  ]
  fns := [
    { lean := "claimStatus", rust := "claim_status",
      cases := [QueryMode.file, QueryMode.changed].flatMap fun mode =>
        allFacts.map fun claim =>
          case (Json.mkObj [("mode", toJson (modeName mode)), ("claim", factsJson claim)])
            (toJson (statusName (claimStatus mode claim))) },
    { lean := "summarize", rust := "summarize",
      cases := [QueryMode.file, QueryMode.changed].flatMap fun mode =>
        claimListSamples.map fun claims =>
          case (Json.mkObj [
              ("mode", toJson (modeName mode)),
              ("claims", arr (claims.map factsJson))
            ]) (summaryJson (summarize mode claims)) },
    { lean := "symbolScanEligible", rust := "symbol_scan_eligible",
      cases := extensionSamples.flatMap fun extension =>
        citedSamples.map fun cited =>
          case (Json.mkObj [
              ("extension", optStringJson extension),
              ("cited", arr (cited.map optStringJson))
            ]) (toJson (symbolScanEligible extension cited)) },
    { lean := "firstSymbolHit", rust := "first_symbol_hit",
      cases := citedSamples.flatMap fun cited =>
        scanSamples.map fun entries =>
          case (Json.mkObj [
              ("cited", arr (cited.map optStringJson)),
              ("entries", arr (entries.map entryJson))
            ]) (optNatJson (firstSymbolHit cited entries)) }
  ]
}

end Nasca.Oracle.ClaimScanVectors
