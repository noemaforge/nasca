/-
# Oracle vectors for `ParamKey.lean`

`anchors` and `accesses` over spans built from one or two pieces: the spellings
the issue names, near misses, keys held in constants, typed extractors, and
lookups in another location. `readKey` over every shape and every short run of
the tokens it inspects.
-/
import NascaProofs.ParamKey
import OracleExport.Gen

namespace Nasca.Oracle.ParamKeyVectors

open Lean Nasca.ParamKey Nasca.Oracle

def punctJson : Punct → Json
  | .scope => toJson "scope"
  | .comma => toJson "comma"
  | .openParen => toJson "openParen"
  | .closeParen => toJson "closeParen"
  | .openBracket => toJson "openBracket"
  | .closeBracket => toJson "closeBracket"
  | .other id => toJson id

def tokenJson : Token → Json
  | .word text => Json.mkObj [("word", toJson text)]
  | .literal text stem => Json.mkObj [("literal", toJson text), ("stem", toJson stem)]
  | .punct symbol => Json.mkObj [("punct", punctJson symbol)]

def shapeJson : Shape → Json
  | .argument => toJson "argument"
  | .stem => toJson "stem"
  | .record => toJson "record"

def formJson (form : Form) : Json :=
  Json.mkObj [("opening", arr (form.opening.map tokenJson)), ("shape", shapeJson form.shape),
    ("location", toJson form.location), ("sure", toJson form.sure)]

def accessJson : Access → Json
  | .key text sure => Json.mkObj [("key", toJson text), ("sure", toJson sure)]
  | .unread => toJson "unread"

/-! Texts: 1 is `max`, 2 is `limit`, 3 is `max=`, 4 is a constant, 10 and up are
the words of the forms. Locations: 0 is the query, 1 the path, 2 a header. -/

def dot : Token := .punct .scope
def lp : Token := .punct .openParen
def rp : Token := .punct .closeParen
def lb : Token := .punct .openBracket
def rb : Token := .punct .closeBracket
def comma : Token := .punct .comma
def equals : Token := .punct (.other 0)

/-- `.strip_prefix("max=")`, `Query().Get("max")`, `req.query`,
`.PathValue("id")`, and `.Header.Get("k")` on any value. -/
def forms : List Form := [
  ⟨[dot, .word 10, lp], .stem, 0, true⟩,
  ⟨[.word 11, lp, rp, dot, .word 12, lp], .argument, 0, true⟩,
  ⟨[.word 13, dot, .word 14], .record, 0, true⟩,
  ⟨[dot, .word 15, lp], .argument, 1, true⟩,
  ⟨[dot, .word 16, dot, .word 12, lp], .argument, 2, false⟩
]

/-- `let limit =`. -/
def binding : List Token := [.word 20, .word 2, equals]

def pieces : List (List Token) := [
  [],
  binding,
  -- strip_prefix("max="), with a trailing comma, without `=`, and with more.
  binding ++ [.word 21, dot, .word 10, lp, .literal 3 (some 1), rp],
  [.word 21, dot, .word 10, lp, .literal 3 (some 1), comma, rp],
  [.word 21, dot, .word 10, lp, .literal 1 none, rp],
  [.word 21, dot, .word 10, lp, .word 4, rp],
  [.word 21, dot, .word 10, lp, .literal 3 (some 1), equals, .word 4, rp],
  -- Query().Get("max"), Get(KEY), and Get without Query().
  binding ++ [.word 11, lp, rp, dot, .word 12, lp, .literal 1 none, rp],
  binding ++ [.word 11, lp, rp, dot, .word 12, lp, .word 4, rp],
  binding ++ [.word 22, dot, .word 12, lp, .literal 1 none, rp],
  -- req.query.max, req.query["max"], req.query[key], req.query, a method call.
  binding ++ [.word 13, dot, .word 14, dot, .word 1],
  binding ++ [.word 13, dot, .word 14, lb, .literal 1 none, rb],
  binding ++ [.word 13, dot, .word 14, lb, .word 4, rb],
  binding ++ [.word 13, dot, .word 14],
  [.word 13, dot, .word 14, dot, .word 23, lp, rp],
  [.word 13, dot, .word 14, dot, .word 2],
  -- PathValue("limit") and Header.Get("max").
  [.word 22, dot, .word 15, lp, .literal 2 none, rp],
  binding ++ [.word 24, dot, .word 16, dot, .word 12, lp, .literal 1 none, rp],
  -- A typed extractor, and the name only inside a string.
  [.word 11, lp, .word 2, rp],
  [.word 25, lp, .literal 2 none, rp]
]

/-- The two pieces are separate statements. -/
def join (a b : List Token) : List Token := a ++ [.punct (.other 1)] ++ b

def spans : List (List Token) := pieces ++ pieces.flatMap fun a => pieces.map (join a)

def runs : List (List Token) :=
  let first : List Token := [.word 1, .literal 1 none, .literal 3 (some 1), dot, lb, lp, rp]
  let more : List Token := [.word 2, .literal 1 none, comma, rp, rb, lp, dot]
  [[]] ++ first.map ([·]) ++ first.flatMap fun a => more.flatMap fun b =>
    [a, b] :: more.map fun c => [a, b, c]

def vectors : Vectors := {
  model := "ParamKey"
  leanFile := "formal/NascaProofs/ParamKey.lean"
  notes := ["Texts, symbols and locations are ids. A literal's `stem` is the id of its text without a final `=`, or null. Every `anchors` and `accesses` case uses the form table given in the first case of `accesses` under `forms`."]
  fns := [
    { lean := "readKey", rust := "read_key",
      cases := [Shape.argument, .stem, .record].flatMap fun shape => runs.map fun run =>
        case (Json.mkObj [("shape", shapeJson shape), ("rest", arr (run.map tokenJson))])
          (toJson (readKey shape run)) },
    { lean := "accesses", rust := "accesses",
      cases := [0, 1, 2].flatMap fun location => pieces.map fun span =>
        case (Json.mkObj [("forms", arr (forms.map formJson)), ("location", toJson location),
          ("tokens", arr (span.map tokenJson))])
          (arr ((accesses forms location span).map accessJson)) },
    { lean := "anchors", rust := "anchors",
      cases := spans.flatMap fun span => [0, 1, 2].flatMap fun location =>
        [1, 2].map fun name =>
        let identifier := span.contains (.word name)
        case (Json.mkObj [("location", toJson location), ("name", toJson name),
          ("identifier", toJson identifier), ("tokens", arr (span.map tokenJson))])
          (toJson (anchors forms location name identifier span)) }
  ]
}

/-! The cases the issue is about, checked by evaluation. -/

-- `let limit = kv.strip_prefix("max=")`: `max` anchors, `limit` does not.
example : anchors forms 0 1 false (pieces[2]!) = true := by decide
example : anchors forms 0 2 true (pieces[2]!) = false := by decide
-- `limit := Query().Get("max")`.
example : anchors forms 0 1 false (pieces[7]!) = true := by decide
example : anchors forms 0 2 true (pieces[7]!) = false := by decide
-- A key in a constant, and a path parameter beside a query lookup: unchanged.
example : anchors forms 0 2 true (pieces[8]!) = true := by decide
example : anchors forms 1 2 true (pieces[7]!) = true := by decide

end Nasca.Oracle.ParamKeyVectors
