/-
# Oracle vectors for `ParamKey.lean`

`anchors` and `accesses` over spans built from one or two pieces: lookups in the
spellings of several languages, the same names bound and unbound, helpers the
table does not know, and lookups in another location. The table has forms that
open at the same token and forms that read one place in different ways.
`readKey` runs over every shape and every short run of the tokens it inspects.
-/
import NascaProofs.ParamKey
import OracleExport.Gen

namespace Nasca.Oracle.ParamKeyVectors

open Lean Nasca.ParamKey Nasca.Oracle

def tokenJson : Token → Json
  | .word text => Json.mkObj [("word", toJson text)]
  | .literal text stem => Json.mkObj [("literal", toJson text), ("stem", toJson stem)]
  | .scope => toJson "scope"
  | .binder => toJson "binder"
  | .opener id => Json.mkObj [("opener", toJson id)]
  | .closer => toJson "closer"
  | .comma => toJson "comma"
  | .stop => toJson "stop"
  | .symbol => toJson "symbol"

def patternJson : Pattern → Json
  | .token token => tokenJson token
  | .anyWord => toJson "anyWord"

def shapeJson : Shape → Json
  | .argument => toJson "argument"
  | .stem => toJson "stem"
  | .labelled label => Json.mkObj [("labelled", toJson label)]
  | .record => toJson "record"

def formJson (form : Form) : Json :=
  Json.mkObj [("opening", arr (form.opening.map patternJson)), ("shape", shapeJson form.shape),
    ("location", toJson form.location), ("annotates", toJson form.annotates)]

def accessJson (access : Access) : Json :=
  Json.mkObj [("key", toJson access.key), ("bound", toJson access.bound)]

/-! Texts: 1 is `max`, 2 is `limit`, 3 is `max=`, 4 is a constant, 5 is another
word, 10 and up are the words of the forms. Locations: 0 is the query, 1 the
path, 2 a header. -/

def w (text : Nat) : Token := .word text
def max : Token := .literal 1 none
def limit : Token := .literal 2 none
def lp : Token := .opener 0
def lb : Token := .opener 1
def lc : Token := .opener 2
def r : Token := .closer

def forms : List Form := [
  -- .strip_prefix("max=")
  ⟨[.token .scope, .token (w 10), .token lp], .stem, 0, false⟩,
  -- Query().Get("max"), and q.Get("max") on any one word
  ⟨[.token (w 11), .token lp, .token r, .token .scope, .token (w 12), .token lp],
    .argument, 0, false⟩,
  ⟨[.anyWord, .token .scope, .token (w 12), .token lp], .argument, 0, false⟩,
  -- args.max, args["max"], and args.get("max") from the same token
  ⟨[.token (w 13)], .record, 0, false⟩,
  ⟨[.token (w 13), .token .scope, .token (w 14), .token lp], .argument, 0, false⟩,
  -- Query(5, alias="max")
  ⟨[.token (w 15), .token lp], .labelled 16, 0, false⟩,
  -- @RequestParam("max") and @RequestParam(name = "max")
  ⟨[.token .symbol, .token (w 17), .token lp], .argument, 0, true⟩,
  ⟨[.token .symbol, .token (w 17), .token lp], .labelled 18, 0, true⟩,
  -- URLParam(r, "max")
  ⟨[.token (w 19), .token lp, .anyWord, .token .comma], .argument, 1, false⟩,
  -- Header.Get("max")
  ⟨[.token (w 20), .token .scope, .token (w 12), .token lp], .argument, 2, false⟩
]

/-- `let limit =`. -/
def bind : List Token := [w 5, w 2, .binder]

def pieces : List (List Token) := [
  [],
  -- strip_prefix("max="): bound, unbound, with a trailing comma, without `=`,
  -- a constant key, a longer expression as the key.
  bind ++ [w 5, .scope, w 10, lp, .literal 3 (some 1), r],
  [w 5, .scope, w 10, lp, .literal 3 (some 1), .comma, r],
  bind ++ [w 5, .scope, w 10, lp, max, r],
  bind ++ [w 5, .scope, w 10, lp, w 4, r],
  bind ++ [w 5, .scope, w 10, lp, .literal 3 (some 1), .symbol, w 4, r],
  -- let limit = q.map(|v| { log(v); v.strip_prefix("max=") }).
  bind ++ [w 5, .scope, w 5, lp, .symbol, lc, w 5, lp, w 5, r, .stop, w 5, .scope, w 10, lp,
    .literal 3 (some 1), r, r, r],
  -- Query().Get("max"), Query().Get(KEY), q.Get("max").
  bind ++ [w 11, lp, r, .scope, w 12, lp, max, r],
  bind ++ [w 11, lp, r, .scope, w 12, lp, w 4, r],
  bind ++ [w 5, .scope, w 12, lp, max, r],
  -- queryInt(r, "limit", 20): a helper outside the table.
  bind ++ [w 5, lp, w 5, .comma, limit, .comma, w 5, r],
  -- args.max, args["max"], args[KEY], args, args.toString(), args.get("max", 5).
  bind ++ [w 13, .scope, w 1],
  bind ++ [w 13, lb, max, r],
  bind ++ [w 13, lb, w 4, r],
  bind ++ [w 13],
  bind ++ [w 13, .scope, w 1, lp, r],
  bind ++ [w 13, .scope, w 14, lp, max, .comma, w 5, r],
  bind ++ [w 13, .scope, w 2],
  -- { limit: args.max, max: args.limit }.
  [lc, w 2, .binder, w 13, .scope, w 1, .comma, w 1, .binder, w 13, .scope, w 2, r],
  -- f(max: int = 1, limit: int = Query(5, alias="max")).
  [w 5, lp, w 1, .binder, w 5, .binder, w 5, .comma, w 2, .binder, w 5, .binder, w 15, lp, w 5,
    .comma, w 16, .binder, max, r, r],
  -- limit = Query(alias=KEY, title="max"), Query(f(alias="max")).
  bind ++ [w 15, lp, w 16, .binder, w 4, .comma, w 5, .binder, max, r],
  bind ++ [w 15, lp, w 5, lp, w 16, .binder, max, r, r],
  -- (@RequestParam("max") int limit, int max), (@RequestParam(name = "max") @Min(1) int limit).
  [lp, .symbol, w 17, lp, max, r, w 5, w 2, .comma, w 5, w 1, r],
  [lp, .symbol, w 17, lp, w 18, .binder, max, .comma, w 5, r, .symbol, w 5, lp, w 1, r, w 5, w 2, r],
  -- limit := URLParam(r, "max"), Header.Get("max"), Header.Get("limit").
  bind ++ [w 19, lp, w 5, .comma, max, r],
  bind ++ [w 20, .scope, w 12, lp, max, r],
  bind ++ [w 20, .scope, w 12, lp, limit, r],
  -- A typed extractor, a binding of its own, and the name in a string only.
  [w 11, lp, w 2, r],
  bind ++ [w 5, .stop, w 13, .scope, w 1],
  [w 5, lp, limit, r]
]

/-- The two pieces as separate statements, and in one group. -/
def spans : List (List Token) :=
  pieces ++ pieces.flatMap fun a => pieces.flatMap fun b =>
    [a ++ [.stop] ++ b, [lp] ++ a ++ [.comma] ++ b ++ [r]]

def runs : List (List Token) :=
  let first : List Token := [w 1, max, .literal 3 (some 1), .scope, lb, lp, r, .comma, w 16]
  let more : List Token := [w 1, w 16, max, .comma, r, lb, lp, .binder]
  [[]] ++ first.map ([·]) ++ first.flatMap fun a => more.flatMap fun b =>
    [a, b] :: (more.map fun c => [a, b, c]) ++
      [[a, b, max, r], [a, b, w 16, .binder, max, .comma]]

def vectors : Vectors := {
  model := "ParamKey"
  leanFile := "formal/NascaProofs/ParamKey.lean"
  notes := ["Texts, openers and locations are ids; openers 0, 1 and 2 are `(`, `[` and `{`. A literal's `stem` is the id of its text without a final `=`, or null. The `anchors` cases use the form table given under `forms` in the `accesses` cases."]
  fns := [
    { lean := "readKey", rust := "read_key",
      cases := [Shape.argument, .stem, .labelled 16, .record].flatMap fun shape =>
        runs.map fun run =>
          case (Json.mkObj [("shape", shapeJson shape), ("rest", arr (run.map tokenJson))])
            (toJson (readKey shape run)) },
    { lean := "accesses", rust := "accesses",
      cases := [0, 1, 2].flatMap fun location => pieces.map fun span =>
        case (Json.mkObj [("forms", arr (forms.map formJson)), ("location", toJson location),
          ("tokens", arr (span.map tokenJson))])
          (arr ((accesses forms location [] span).map accessJson)) },
    { lean := "anchors", rust := "anchors",
      cases := spans.flatMap fun span => [1, 2].map fun name =>
        let identifier := span.contains (.word name)
        case (Json.mkObj [("name", toJson name), ("identifier", toJson identifier),
          ("tokens", arr (span.map tokenJson))])
          (toJson ([0, 1, 2].map fun location =>
            anchors forms location name identifier span)) }
  ]
}

/-! The cases the issue and its review are about. In each, `max` is 1 and
`limit` is 2. -/

def says (name : Nat) (span : List Token) : Bool :=
  anchors forms 0 name (span.contains (.word name)) span

-- The code reads `max` into `limit`: strip_prefix, a block, Query().Get, q.Get,
-- args.max, args["max"], args.get("max", 5), alias="max", @RequestParam.
example : ([1, 6, 7, 9, 11, 12, 16, 19, 22, 23].map fun i =>
    (says 1 pieces[i]!, says 2 pieces[i]!)) = List.replicate 10 (true, false) := by decide
-- A constant key, a helper, a record passed on whole, a typed extractor.
example : ([4, 8, 10, 14, 27].map fun i => says 2 pieces[i]!) = List.replicate 5 true := by decide
-- A lookup beside a helper refuses neither name.
example : says 1 (pieces[2]! ++ [.stop] ++ pieces[10]!) = true ∧
    says 2 (pieces[2]! ++ [.stop] ++ pieces[10]!) = true := by decide

end Nasca.Oracle.ParamKeyVectors
