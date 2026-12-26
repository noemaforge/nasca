/-
# Oracle vectors for `ClaimScan.lean`

* `locateAtBase` on a missing file and files of 0, 1 and 5 lines x every
  range with ends up to 6.
* `claimStatus` on both modes x every combination of the five claim facts.
* `summarize` on both modes x representative claim lists (empty, all
  filtered, filtered-but-changed, not at the base, mixed).
* `symbolScanEligible` on lexer-mode, other-language, prose, data and missing
  extensions x representative cited-extension lists (none, Rust, Java, YAML,
  no extension).
* `scanSkip` on limits, sizes at, below and above them, with and without a NUL.
* `firstSymbolHit` and `symbolAnswer` on representative scans x cited lists x
  size limits: markdown-only
  occurrence, prose before source, a Java sibling, ineligible-only, no
  occurrence, first of several hits, a YAML sibling of a cited YAML file, and
  occurrences only in, before or after a file that is too large or binary,
  skipped files between readable ones, both reasons at once, and scans that
  include a cited file.
* `snippetSearch` on scans with the cited file, readable files and skipped
  files, with and without the snippet.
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
  | .notFound => "notFound"
  | .direct => "direct"
  | .nearby => "nearby"
  | .unchanged => "unchanged"

def locationName : BaseLocation → String
  | .found => "found"
  | .fileMissing => "fileMissing"
  | .rangeInvalid => "rangeInvalid"

def skipJson : Option SkipReason → Json
  | none => Json.null
  | some .tooLarge => toJson "tooLarge"
  | some .binary => toJson "binary"

def skipCountsJson (counts : SkipCounts) : Json :=
  Json.mkObj [("tooLarge", toJson counts.tooLarge), ("binary", toJson counts.binary)]

def answerJson : SearchAnswer → Json
  | .found path => Json.mkObj [("found", toJson path)]
  | .absent => toJson "absent"
  | .incomplete skipped => Json.mkObj [("incomplete", skipCountsJson skipped)]

def optStringJson : Option String → Json
  | none => Json.null
  | some s => toJson s

def citedFileJson (file : CitedFile) : Json :=
  Json.mkObj [("path", toJson file.path), ("extension", optStringJson file.extension)]

def factsJson (claim : ClaimFacts) : Json :=
  Json.mkObj [
    ("passesFilter", toJson claim.passesFilter),
    ("revComparable", toJson claim.revComparable),
    ("atBase", toJson (locationName claim.atBase)),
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
    ("notFound", toJson s.notFound),
    ("unchanged", toJson s.unchanged),
    ("filtered", toJson s.filtered)
  ]

def entryJson (entry : ScanEntry) : Json :=
  Json.mkObj [
    ("path", toJson entry.path),
    ("extension", optStringJson entry.extension),
    ("size", toJson entry.size),
    ("hasNul", toJson entry.hasNul),
    ("symbolInCode", toJson entry.symbolInCode)
  ]

def snippetEntryJson (entry : SnippetEntry) : Json :=
  Json.mkObj [
    ("path", toJson entry.path),
    ("size", toJson entry.size),
    ("hasNul", toJson entry.hasNul),
    ("hasSnippet", toJson entry.hasSnippet)
  ]

def snippetSearchJson (search : SnippetSearch) : Json :=
  Json.mkObj [
    ("hits", toJson search.hits),
    ("skipped", skipCountsJson search.skipped)
  ]

def allFacts : List ClaimFacts :=
  [false, true].flatMap fun passes =>
    [false, true].flatMap fun comparable =>
      [BaseLocation.found, .fileMissing, .rangeInvalid].flatMap fun located =>
        [false, true].flatMap fun direct =>
          [false, true].map fun nearby =>
            { passesFilter := passes, revComparable := comparable, atBase := located,
              direct := direct, nearby := nearby }

def fact (passes comparable direct nearby : Bool) (located : BaseLocation := .found) :
    ClaimFacts :=
  { passesFilter := passes, revComparable := comparable, atBase := located, direct := direct,
    nearby := nearby }

/-- Line counts of the cited file at the base, `none` when it is missing. -/
def lineCountSamples : List (Option Nat) := [none, some 0, some 1, some 5]

def claimListSamples : List (List ClaimFacts) := [
  [],
  [fact false true true false, fact false true false false],
  [fact true true true false, fact false true true false, fact true true false false],
  [fact true true true false, fact true true false true, fact true false true false,
    fact true true false false, fact false true false true],
  [fact true true false false, fact true true false false .fileMissing,
    fact true true false false .rangeInvalid, fact true true true false .rangeInvalid,
    fact true false false false .fileMissing, fact false true false false .fileMissing],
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

/-- Cited files for the scans. Path 0 is in no sample; path 1 is in most. -/
def citedFileSamples : List (List CitedFile) := [
  [], [{ path := 0, extension := some "rs" }], [{ path := 1, extension := some "rs" }],
  [{ path := 0, extension := some "java" }],
  [{ path := 0, extension := some "yaml" }, { path := 2, extension := some "rs" }],
  [{ path := 0, extension := none }]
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
   { path := 2, extension := some "kt", symbolInCode := false }],
  [{ path := 1, extension := some "rs", size := 101, symbolInCode := true }],
  [{ path := 1, extension := some "rs", size := 100, symbolInCode := true }],
  [{ path := 1, extension := some "bin", size := 9, hasNul := true, symbolInCode := true }],
  [{ path := 1, extension := some "rs", size := 101, hasNul := true, symbolInCode := false }],
  [{ path := 1, extension := some "rs", size := 101, symbolInCode := true },
   { path := 2, extension := some "rs", size := 9, symbolInCode := true }],
  [{ path := 1, extension := some "rs", size := 9, symbolInCode := true },
   { path := 2, extension := some "rs", size := 101, symbolInCode := false }],
  [{ path := 1, extension := some "md", size := 101, symbolInCode := true },
   { path := 2, extension := none, size := 9, hasNul := true, symbolInCode := true }],
  [{ path := 1, extension := some "yaml", size := 101, symbolInCode := true }],
  [{ path := 1, extension := some "rs", size := 9, hasNul := true, symbolInCode := true },
   { path := 2, extension := some "rs", size := 9, symbolInCode := true }],
  [{ path := 1, extension := some "rs", size := 9, symbolInCode := true },
   { path := 2, extension := some "rs", size := 9, hasNul := true, symbolInCode := true }],
  [{ path := 1, extension := some "rs", size := 9, symbolInCode := false },
   { path := 2, extension := some "go", size := 101, symbolInCode := false },
   { path := 3, extension := some "rs", size := 9, symbolInCode := false }],
  [{ path := 1, extension := some "rs", size := 101, symbolInCode := false },
   { path := 2, extension := some "rs", size := 9, hasNul := true, symbolInCode := false },
   { path := 3, extension := some "go", size := 101, hasNul := true, symbolInCode := true },
   { path := 4, extension := some "rs", size := 9, symbolInCode := false }]
]

/-- Size limits: none, one that the samples straddle, one above them all. -/
def limitSamples : List Nat := [0, 100, 200]

/-- The cited file is path 1. -/
def snippetSamples : List (List SnippetEntry) := [
  [],
  [{ path := 1, hasSnippet := true }],
  [{ path := 1, size := 101, hasSnippet := false }, { path := 2, size := 9, hasSnippet := false }],
  [{ path := 2, size := 9, hasSnippet := true }, { path := 3, size := 100, hasSnippet := true }],
  [{ path := 2, size := 101, hasSnippet := true }],
  [{ path := 2, size := 9, hasNul := true, hasSnippet := true }],
  [{ path := 2, size := 9, hasSnippet := true }, { path := 3, size := 101, hasSnippet := true }],
  [{ path := 2, size := 101, hasNul := true, hasSnippet := false },
   { path := 3, size := 9, hasSnippet := false }],
  [{ path := 2, size := 101, hasSnippet := true }, { path := 3, size := 9, hasSnippet := true }],
  [{ path := 2, size := 9, hasNul := true, hasSnippet := true },
   { path := 3, size := 9, hasSnippet := true }],
  [{ path := 1, size := 101, hasSnippet := true }, { path := 2, size := 101, hasSnippet := false },
   { path := 3, size := 9, hasNul := true, hasSnippet := false },
   { path := 4, size := 101, hasNul := true, hasSnippet := false }]
]

def vectors : Vectors := {
  model := "ClaimScan"
  leanFile := "ClaimScan"
  notes := [
    encodingNote,
    "ClaimFacts is {\"passesFilter\": Bool, \"revComparable\": Bool, \"atBase\": BaseLocation, \"direct\": Bool, \"nearby\": Bool}; QueryMode is \"file\"|\"changed\"; ClaimStatus is \"filtered\"|\"matched\"|\"notComparable\"|\"notFound\"|\"direct\"|\"nearby\"|\"unchanged\"; BaseLocation is \"found\"|\"fileMissing\"|\"rangeInvalid\".",
    "locateAtBase input: {\"lines\": null or Nat, \"start\": Nat, \"stop\": Nat}; output: BaseLocation.",
    "claimStatus input: {\"mode\": QueryMode, \"claim\": ClaimFacts}; output: ClaimStatus. summarize input: {\"mode\": QueryMode, \"claims\": [ClaimFacts]}; output: Summary with fields checked, matched, direct, nearby, notComparable, notFound, unchanged, filtered.",
    "Extensions are lower-case strings or null (no extension). symbolScanEligible input: {\"extension\": null or String, \"cited\": [null or String]}; output: Bool. firstSymbolHit input: {\"limit\": Nat, \"cited\": [{\"path\": Nat, \"extension\": null or String}], \"entries\": [{\"path\": Nat, \"extension\": null or String, \"size\": Nat, \"hasNul\": Bool, \"symbolInCode\": Bool}]}; output: null or Nat. symbolAnswer has the same input; output: {\"found\": Nat}|\"absent\"|{\"incomplete\": SkipCounts}, where SkipCounts is {\"tooLarge\": Nat, \"binary\": Nat}.",
    "scanSkip input: {\"limit\": Nat, \"size\": Nat, \"hasNul\": Bool}; output: null|\"tooLarge\"|\"binary\". A limit of 0 is no limit. snippetSearch input: {\"limit\": Nat, \"cited\": Nat, \"entries\": [{\"path\": Nat, \"size\": Nat, \"hasNul\": Bool, \"hasSnippet\": Bool}]}; output: {\"hits\": [Nat], \"skipped\": SkipCounts}."
  ]
  fns := [
    { lean := "locateAtBase", rust := "locate_at_base",
      cases := lineCountSamples.flatMap fun lines =>
        (List.range 7).flatMap fun start =>
          (List.range 7).map fun stop =>
            case (Json.mkObj [
                ("lines", optNatJson lines), ("start", toJson start), ("stop", toJson stop)
              ]) (toJson (locationName (locateAtBase lines start stop))) },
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
    { lean := "scanSkip", rust := "scan_skip",
      cases := [0, 1, 100].flatMap fun limit =>
        [0, 1, 2, 99, 100, 101].flatMap fun size =>
          [false, true].map fun hasNul =>
            case (Json.mkObj [
                ("limit", toJson limit), ("size", toJson size), ("hasNul", toJson hasNul)
              ]) (skipJson (scanSkip limit size hasNul)) },
    { lean := "firstSymbolHit", rust := "first_symbol_hit",
      cases := limitSamples.flatMap fun limit =>
        citedFileSamples.flatMap fun cited =>
          scanSamples.map fun entries =>
            case (Json.mkObj [
                ("limit", toJson limit),
                ("cited", arr (cited.map citedFileJson)),
                ("entries", arr (entries.map entryJson))
              ]) (optNatJson (firstSymbolHit limit cited entries)) },
    { lean := "symbolAnswer", rust := "symbol_answer",
      cases := limitSamples.flatMap fun limit =>
        citedFileSamples.flatMap fun cited =>
          scanSamples.map fun entries =>
            case (Json.mkObj [
                ("limit", toJson limit),
                ("cited", arr (cited.map citedFileJson)),
                ("entries", arr (entries.map entryJson))
              ]) (answerJson (symbolAnswer limit cited entries)) },
    { lean := "snippetSearch", rust := "snippet_search",
      cases := limitSamples.flatMap fun limit =>
        snippetSamples.map fun entries =>
          case (Json.mkObj [
              ("limit", toJson limit),
              ("cited", toJson (1 : Nat)),
              ("entries", arr (entries.map snippetEntryJson))
            ]) (snippetSearchJson (snippetSearch limit 1 entries)) }
  ]
}

end Nasca.Oracle.ClaimScanVectors
