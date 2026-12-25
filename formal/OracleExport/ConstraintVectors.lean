/-
# Oracle vectors for `Constraint.lean`

The two anchors over every span of up to four tokens from a small alphabet, and
`keptValues`, `keptBounds` and `written` over every short list.
-/
import NascaProofs.Constraint
import OracleExport.Gen

namespace Nasca.Oracle.ConstraintVectors

open Lean Nasca.Constraint Nasca.Oracle

def tokenJson : Token → Json
  | .literal text => Json.mkObj [("literal", toJson text)]
  | .number value => Json.mkObj [("number", toJson value)]
  | .word text => Json.mkObj [("word", toJson text)]
  | .renamed => toJson "renamed"
  | .assign => toJson "assign"
  | .opener => toJson "opener"
  | .symbol => toJson "symbol"

def valueJson : Value → Json
  | .text id => Json.mkObj [("text", toJson id)]
  | .number value => Json.mkObj [("number", toJson value)]

/-- Every list of at most `length` items. -/
def upTo {α : Type} (items : List α) : (length : Nat) → List (List α)
  | 0 => [[]]
  | length + 1 => [] :: items.flatMap fun item => (upTo items length).map (item :: ·)

/-! Text 1 is the value and 2 another one. As labels, 1 means the keywords 0 and
1, 2 means keyword 1, 3 means none, and 4 is not known. -/

def meanings : Meanings := [(1, [0, 1]), (2, [1]), (3, [])]

def valueSpans : List (List Token) :=
  upTo [.literal 1, .literal 2, .number 1, .word 1, .word 2, .renamed, .assign, .symbol] 4

def boundSpans : List (List Token) :=
  upTo [.number 1, .number 2, .word 1, .word 2, .word 3, .word 4, .assign, .opener, .symbol] 4

def checked : List (List (Nat × Bool)) :=
  upTo [(1, true), (1, false), (2, true), (2, false)] 4

def checkedJson (items : List (Nat × Bool)) : Json :=
  arr (items.map fun item => arr [toJson item.1, toJson item.2])

def vectors : Vectors where
  model := "Constraint"
  leanFile := "Constraint"
  notes := [
    encodingNote,
    "Tokens with an id are objects, as in {\"word\": 1}. The spans are every list of at most four tokens from the alphabet in formal/OracleExport/ConstraintVectors.lean.",
    "valueAnchors gives the answers for the texts 1 and 2 and the number 1; boundAnchors those for the keywords 0 and 1, both with the value 1 and no label before the span."
  ]
  fns := [
    { lean := "valueAnchors", rust := "value_anchors",
      cases := valueSpans.map fun span => case (arr (span.map tokenJson))
        (toJson ([.text 1, .text 2, .number 1].map (valueAnchors · span))) },
    { lean := "boundAnchors", rust := "bound_anchors",
      cases := boundSpans.map fun span => case (arr (span.map tokenJson))
        (toJson ([0, 1].map fun keyword => boundAnchors meanings keyword 1 none span)) },
    { lean := "keptValues", rust := "kept_values",
      cases := checked.map fun items => case (checkedJson items) (toJson (keptValues items)) },
    { lean := "keptBounds", rust := "kept_bounds",
      cases := checked.map fun items => case (checkedJson items) (toJson (keptBounds items)) },
    { lean := "written", rust := "written",
      cases := [false, true].flatMap fun nullable => (upTo [1, 2, 3] 3).map fun values =>
        case (Json.mkObj [("nullable", toJson nullable), ("values", toJson values)])
          (arr ((written nullable values).map optNatJson)) }
  ]

-- Pydantic's `Field(default=10, ge=1)`, with 1 for `ge` and 3 for `default`.
def field : List Token :=
  [.symbol, .opener, .word 3, .assign, .number 10, .symbol, .word 1, .assign, .number 1, .symbol]
example : boundAnchors meanings 0 1 none field = true := by decide
example : boundAnchors meanings 0 10 none field = false := by decide

end Nasca.Oracle.ConstraintVectors
