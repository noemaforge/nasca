/-
# Oracle vectors for `Constraint.lean`

The two anchors over every span of up to three tokens, and of four from a smaller
alphabet, and `keptValues`, `keptBounds` and `written` over every short list.
-/
import NascaProofs.Constraint
import OracleExport.Gen

namespace Nasca.Oracle.ConstraintVectors

open Lean Nasca.Constraint Nasca.Oracle

def tokenJson : Token → Json
  | .literal text => Json.mkObj [("literal", toJson text)]
  | .number value => Json.mkObj [("number", toJson value)]
  | .member texts => Json.mkObj [("member", toJson texts)]
  | .label text => Json.mkObj [("label", toJson text)]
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

/-- Every token: the short spans cover each pair and triple of them. -/
def alphabet : List Token :=
  [.literal 1, .literal 2, .number 1, .number 2, .member [1], .member [2, 1], .label 1, .label 3,
    .renamed, .assign, .opener, .symbol]

def valueSpans : List (List Token) :=
  upTo alphabet 3 ++
    (upTo [.literal 2, .number 1, .member [1], .renamed, .assign, .symbol] 4).filter (·.length == 4)

def boundSpans : List (List Token) :=
  upTo alphabet 3 ++
    (upTo [.number 1, .number 2, .label 1, .label 2, .label 3, .label 4, .assign, .opener]
      4).filter (·.length == 4)

/-- A label reaches the next token and no further. -/
def farSpans : List (List Token) :=
  [1, 3].flatMap fun label => [Token.assign, .opener].flatMap fun mark => alphabet.map fun token =>
    [.label label, mark, token, .number 1]

def checked : List (List (Nat × Bool)) :=
  upTo [(1, true), (1, false), (2, true), (2, false)] 4

def checkedJson (items : List (Nat × Bool)) : Json :=
  arr (items.map fun item => arr [toJson item.1, toJson item.2])

def vectors : Vectors where
  model := "Constraint"
  leanFile := "Constraint"
  notes := [
    encodingNote,
    "Tokens with an id are objects, as in {\"label\": 1}. The spans are every list of at most three tokens, and those of four from a smaller alphabet, as listed in formal/OracleExport/ConstraintVectors.lean.",
    "valueAnchors gives the answers for the texts 1 and 2 and the number 1; boundAnchors those for the keywords 0 and 1, both with the value 1 and no label before the span."
  ]
  fns := [
    { lean := "valueAnchors", rust := "value_anchors",
      cases := valueSpans.map fun span => case (arr (span.map tokenJson))
        (toJson ([.text 1, .text 2, .number 1].map (valueAnchors · span))) },
    { lean := "boundAnchors", rust := "bound_anchors",
      cases := (boundSpans ++ farSpans).map fun span => case (arr (span.map tokenJson))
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

/-! Label 1 is `ge`, 3 is `default`, `Field` or the parameter's own name. -/

-- Pydantic's `Field(default=10, ge=1)`.
def field : List Token :=
  [.label 3, .opener, .label 3, .assign, .number 10, .symbol, .label 1, .assign, .number 1, .symbol]
example : boundAnchors meanings 0 1 none field = true := by decide
example : boundAnchors meanings 0 10 none field = false := by decide
-- FastAPI's `limit: int = Query(20, ge=1)`, and `limit: int = 10`.
def query : List Token :=
  [.label 3, .assign, .label 3, .opener, .number 20, .symbol, .label 1, .assign, .number 1, .symbol]
example : boundAnchors meanings 0 1 none query = true := by decide
example : boundAnchors meanings 0 20 none query = false := by decide
example : boundAnchors meanings 0 10 none [.label 3, .assign, .number 10] = false := by decide
-- `limit: Annotated[int, Query(ge=1)] = 10`: the type keeps its bound, and the
-- default is still labelled.
def annotated : List Token :=
  [.label 3, .assign, .symbol, .symbol, .symbol, .label 3, .opener, .label 1, .assign, .number 1,
    .symbol, .symbol, .symbol, .label 3, .assign, .number 10]
example : boundAnchors meanings 0 1 none annotated = true := by decide
example : boundAnchors meanings 0 10 none annotated = false := by decide

end Nasca.Oracle.ConstraintVectors
