/-
# Oracle vectors for `GapSummary.lean`

`summarize` over every list of up to three rows of three capabilities, one of
them the probe, and over some longer lists. `rebase` over every pair of bases of
up to two tokens and every pointer of up to three.
-/
import NascaProofs.GapSummary
import OracleExport.Gen

namespace Nasca.Oracle.GapSummaryVectors

open Lean Nasca.GapSummary Nasca.Oracle

def statusName : Status → String
  | .known => "known"
  | .absent => "absent"
  | .unknown => "unknown"
  | .notApplicable => "notApplicable"

def rowJson (row : Row) : Json :=
  Json.mkObj [("capability", toJson row.capability), ("status", toJson (statusName row.status))]

def tallyJson (tally : Tally) : Json :=
  Json.mkObj [("known", toJson tally.known), ("unknown", toJson tally.unknown)]

def gapJson (gap : Gap) : Json :=
  Json.mkObj [("capability", toJson gap.capability), ("unknown", toJson gap.unknown)]

def summaryJson (summary : Summary) : Json :=
  Json.mkObj [("documented", tallyJson summary.documented), ("probed", tallyJson summary.probed),
    ("gaps", arr (summary.gaps.map gapJson))]

/-- Every list of exactly `n` of the values. -/
def listsOf (values : List α) : Nat → List (List α)
  | 0 => [[]]
  | n + 1 => values.flatMap fun value => (listsOf values n).map (value :: ·)

def upTo (values : List α) (n : Nat) : List (List α) :=
  (List.range (n + 1)).flatMap (listsOf values)

def rows : List Row :=
  [0, 1, 2].flatMap fun capability =>
    [.known, .absent, .unknown, .notApplicable].map fun status => ⟨capability, status⟩

def longer : List (List Row) :=
  let open' (capabilities : List Nat) := capabilities.map fun c => (⟨c, .unknown⟩ : Row)
  [open' [5, 3, 3, 4, 4, 1, 1, 1], open' [2, 3, 4, 5, 6], open' [6, 5, 4, 3, 2],
    open' [4, 2, 4, 2, 3, 3] ++ rows, open' ((List.range 14).flatMap fun c => [c, 13 - c, c % 3]), rows ++ rows ++ open' [9, 9, 9, 0]]

def vectors : Vectors := {
  model := "GapSummary"
  leanFile := "GapSummary"
  notes := ["Capabilities and pointer tokens are opaque natural numbers. Capability 1 is the probe."]
  fns := [
    { lean := "summarize", rust := "summarize",
      cases := (upTo rows 3 ++ longer).map fun rows =>
        case (Json.mkObj [("probe", toJson 1), ("rows", arr (rows.map rowJson))])
          (summaryJson (summarize 1 rows)) },
    { lean := "rebase", rust := "rebase",
      cases := (upTo [1, 2] 2).flatMap fun old => (upTo [1, 2] 2).flatMap fun new =>
        (upTo [1, 2] 3).map fun pointer =>
          case (Json.mkObj [("old", toJson old), ("new", toJson new), ("pointer", toJson pointer)])
            (toJson (rebase old new pointer)) }
  ]
}

end Nasca.Oracle.GapSummaryVectors
