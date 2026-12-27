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
  | .binder names => Json.mkObj [("binder", toJson names)]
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
  | .labelledWith label companion =>
    Json.mkObj [("labelledWith", Json.mkObj [("label", toJson label), ("companion", toJson companion)])]
  | .record => toJson "record"

def bindingRhsJson : BindingRhs → Json
  | .lit val => Json.mkObj [("lit", toJson val)]
  | .alias target => Json.mkObj [("alias", toJson target)]

def bindingJson (entry : Nat × BindingRhs) : Json :=
  Json.mkObj [("key", toJson entry.1), ("rhs", bindingRhsJson entry.2)]

def formJson (form : Form) : Json :=
  Json.mkObj [("opening", arr (form.opening.map patternJson)), ("shape", shapeJson form.shape),
    ("location", toJson form.location), ("annotates", toJson form.annotates)]

def accessJson (access : Access) : Json :=
  Json.mkObj [("key", toJson access.key), ("bound", toJson access.bound)]

/-! Texts: 1 is `max`, 2 is `limit`, 3 is `max=`, 4 is a constant (e.g.
`DEFAULT_PASSCODE_HEADER`), 5 is another word, 6-9 are additional constant /
field identifiers, 10 and up are the words of the forms (16 is `name`/`alias`,
22 is `value`, 23 is `Header`). Locations: 0 is the query, 1 the path, 2 a
request/API-key header, 3 a response header (`HeaderUse::Set`). -/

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
  -- Query().Get("max"), and q.Get("max") for a variable q that holds the query
  ⟨[.token (w 11), .token lp, .token r, .token .scope, .token (w 12), .token lp],
    .argument, 0, false⟩,
  ⟨[.token (w 21), .token .scope, .token (w 12), .token lp], .argument, 0, false⟩,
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
  -- Header.Get("max") (request/API-key header, location 2)
  ⟨[.token (w 20), .token .scope, .token (w 12), .token lp], .argument, 2, false⟩,
  -- Blood Header { name: "max", value: ... } (response header, location 3)
  ⟨[.token (w 23), .token lc], .labelledWith 16 22, 3, false⟩
]

/-- `let limit =`. -/
def bind : List Token := [w 5, w 2, .binder [2]]

/-- A binder that names the word before it. -/
def named (text : Nat) : List Token := [w text, .binder [text]]

/-- `@RequestParam(`. -/
def annotation : List Token := [.symbol, w 17, lp]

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
  bind ++ [w 21, .scope, w 12, lp, max, r],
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
  [lc] ++ named 2 ++ [w 13, .scope, w 1, .comma] ++ named 1 ++ [w 13, .scope, w 2, r],
  -- f(max: int = 1, limit: int = Query(5, alias="max")).
  [w 5, lp] ++ named 1 ++ [w 5, .binder [1], w 5, .comma] ++ named 2 ++ [w 5, .binder [2], w 15,
    lp, w 5, .comma] ++ named 16 ++ [max, r, r],
  -- limit = Query(alias=KEY, title="max"), Query(f(alias="max")).
  bind ++ [w 15, lp] ++ named 16 ++ [w 4, .comma] ++ named 5 ++ [max, r],
  bind ++ [w 15, lp, w 5, lp] ++ named 16 ++ [max, r, r],
  -- (@RequestParam("max") int limit, int max), (@RequestParam(name = "max") @Min(1) int limit).
  [lp, .symbol, w 17, lp, max, r, w 5, w 2, .comma, w 5, w 1, r],
  [lp] ++ annotation ++ named 18 ++ [max, .comma, w 5, r, .symbol, w 5, lp, w 1, r, w 5, w 2, r],
  -- The same with more after the variable: another statement, the end of the
  -- list, a type and default, a comma or a call inside an annotation.
  annotation ++ [max, r, w 5, w 2, .stop, w 5, w 1],
  [lp] ++ annotation ++ [limit, r, w 5, w 1, r, w 2],
  annotation ++ [max, r] ++ named 2 ++ [w 5, .binder [2], w 1],
  annotation ++ [max, r, .symbol, w 5, lp, w 5, .comma, w 5, r, w 5, w 2],
  annotation ++ [max, .comma, w 5, lp, w 5, r, r, w 5, w 2],
  -- @RequestParam("max", name = "limit") int x: two forms from one token.
  annotation ++ [max, .comma] ++ named 18 ++ [limit, r, w 5],
  -- limit := URLParam(r, "max"), Header.Get("max"), Header.Get("limit").
  bind ++ [w 19, lp, w 5, .comma, max, r],
  bind ++ [w 20, .scope, w 12, lp, max, r],
  bind ++ [w 20, .scope, w 12, lp, limit, r],
  -- A typed extractor, a binding of its own, and the name in a string only.
  [w 11, lp, w 2, r],
  bind ++ [w 5, .stop, w 13, .scope, w 1],
  [w 5, lp, limit, r],
  -- limit = f(x, args.max), limit = f(x) or args.max.
  bind ++ [w 5, lp, w 5, .comma, w 13, .scope, w 1, r],
  bind ++ [w 5, lp, w 5, r, .symbol, w 13, .scope, w 1],
  -- limit, err := f(args.max); limit = limit or args.max; limit = min(limit, args.max).
  [w 2, .comma, w 5, .binder [2, 5], w 5, lp, w 13, .scope, w 1, r],
  bind ++ [w 2, .symbol, w 13, .scope, w 1],
  bind ++ [w 5, lp, w 2, .comma, w 13, .scope, w 1, r],
  -- f("limit" + x, limit), "limit": limit.
  [w 5, lp, limit, .symbol, w 5, .comma, w 2, r],
  [lc, limit, .symbol, w 2, r],
  -- limit: T = limit or args.max; limit: T = args.max.
  [w 5, w 2, .binder [2], w 5, .binder [2], w 2, .symbol, w 13, .scope, w 1],
  [w 5, w 2, .binder [2], w 5, .binder [2], w 13, .scope, w 1],
  -- limit = URLParam("limit", "max"): not one word.
  bind ++ [w 19, lp, limit, .comma, max, r],
  -- @RequestParam("max") @Size(min = 5) int limit.
  annotation ++ [max, r, .symbol, w 5, lp] ++ named 5 ++ [w 5, r, w 5, w 2],
  -- err, limit := args.max.
  [w 5, .comma, w 2, .binder [5, 2], w 13, .scope, w 1],
  -- limit = args.max; x["limit"], and "limit", x; limit = args.max.
  bind ++ [w 13, .scope, w 1, .stop, w 5, lb, limit, r],
  [limit, .comma, w 5, .stop] ++ bind ++ [w 13, .scope, w 1],
  -- if Some(limit) = f(x) { n = args.max }: the body is not bound to limit.
  [w 5, w 5, lp, w 2, r, .binder [2], w 5, lp, w 5, r, .stop, lc] ++ named 5 ++
    [w 13, .scope, w 1, r],
  -- limit = x = args.max.
  named 2 ++ named 5 ++ [w 13, .scope, w 1]
]

/-- The two pieces as separate statements, and in one group. -/
def spans : List (List Token) :=
  pieces ++ pieces.flatMap fun a => pieces.flatMap fun b =>
    [a ++ [.stop] ++ b, [lp] ++ a ++ [.comma] ++ b ++ [r]]

def runs : List (List Token) :=
  let first : List Token := [w 1, max, .literal 3 (some 1), .scope, lb, lp, r, .comma, w 16]
  let more : List Token := [w 1, w 16, max, .comma, r, lb, lp, .binder [1]]
  [[]] ++ first.map ([·]) ++ first.flatMap fun a => more.flatMap fun b =>
    [a, b] :: (more.map fun c => [a, b, c]) ++
      [[a, b, max, r], [a, b, w 16, .binder [16], max, .comma]]

/-- Positive and negative runs for `Shape.labelledWith 16 22` (issue #210):
Blood `Header { name: ..., value: ... }` literals. -/
def labelledWithRuns : List (List Token) := [
  -- Both field orders with literal values.
  named 16 ++ [max, .comma] ++ named 22 ++ [limit, r],
  named 22 ++ [limit, .comma] ++ named 16 ++ [max, r],
  -- Compound balanced expression for value (e.g. call with comma), both orders.
  named 16 ++ [max, .comma] ++ named 22 ++ [w 5, lp, w 5, .comma, w 5, r, r],
  named 22 ++ [w 5, lp, w 5, .comma, w 5, r, .comma] ++ named 16 ++ [max, r],
  -- Shadowed key label inside a nested call in value; outer key still wins.
  named 22 ++ [w 5, lp] ++ named 16 ++ [limit, r, .comma] ++ named 16 ++ [max, r],
  -- Extra fields and trailing commas.
  named 5 ++ [w 5, .comma] ++ named 22 ++ [limit, .comma] ++ named 16 ++ [max, .comma, r],
  named 16 ++ [max, .comma] ++ named 22 ++ [limit, .comma, r],
  -- Missing companion value.
  named 16 ++ [max, r],
  -- Empty companion value (closer, comma, stop, stray binder, truncated).
  named 16 ++ [max, .comma] ++ named 22 ++ [r],
  named 16 ++ [max, .comma] ++ named 22 ++ [.comma, r],
  named 16 ++ [max, .comma] ++ named 22 ++ [.stop, r],
  named 16 ++ [max, .comma] ++ named 22 ++ [.binder [5], r],
  named 16 ++ [max, .comma] ++ named 22,
  named 22 ++ [.comma] ++ named 16 ++ [max, r],
  -- Non-literal key (single identifier and scoped chain).
  named 16 ++ [w 4, .comma] ++ named 22 ++ [limit, r],
  named 16 ++ [w 5, .scope, w 6, .comma] ++ named 22 ++ [limit, r],
  named 22 ++ [limit, .comma] ++ named 16 ++ [w 5, .scope, w 6, r],
  -- Compound expression for key.
  named 16 ++ [max, .symbol, w 5, .comma] ++ named 22 ++ [limit, r],
  -- Statement stop instead of comma between fields.
  named 16 ++ [max, .stop] ++ named 22 ++ [limit, r],
  -- Nested/shadowed labels outside depth 0.
  named 5 ++ [lc] ++ named 16 ++ [max, .comma] ++ named 22 ++ [limit, r, r],
  named 16 ++ [max, .comma] ++ named 5 ++ [lc] ++ named 22 ++ [limit, r, r],
  named 5 ++ [lc] ++ named 16 ++ [max, r, .comma] ++ named 22 ++ [limit, r],
  -- Companion or key outside the closing brace.
  named 16 ++ [max, r, lc] ++ named 22 ++ [limit, r],
  named 22 ++ [limit, r, lc] ++ named 16 ++ [max, r]
]

/-- Constant and default-field binding tables for issue #211. -/
def bindingTables : List Bindings := [
  [],
  [(4, .lit 1)],
  [(6, .alias 4), (4, .lit 1)],
  [(7, .alias 6), (6, .alias 4), (4, .lit 1)],
  [(4, .lit 1), (4, .lit 1)],
  [(6, .alias 4), (6, .alias 4), (4, .lit 1), (4, .lit 1)],
  [(4, .lit 1), (4, .lit 2)],
  [(4, .lit 1), (4, .alias 6), (6, .lit 1)],
  [(6, .alias 4), (6, .alias 7), (4, .lit 1), (7, .lit 2)],
  [(6, .alias 4), (4, .lit 1), (4, .lit 2)],
  [(4, .alias 4)],
  [(4, .alias 6), (6, .alias 4)],
  [(4, .alias 6), (6, .alias 7), (7, .alias 4)],
  [(8, .alias 4), (4, .alias 6), (6, .alias 4)],
  [(6, .alias 9)],
  [(4, .lit 1), (6, .alias 4), (7, .alias 8), (8, .alias 7), (9, .lit 1), (9, .lit 2)]
]

/-- Key-slot runs for `readKeyWith` covering literals, single identifiers,
scoped member chains, calls/expressions (rejected), and `labelledWith`. -/
def bindingRuns : List (List Token) := [
  [max, r],
  [w 4, r],
  [w 6, .comma, w 5, r],
  [w 5, .scope, w 6, r],
  [w 5, .scope, w 5, .scope, w 4, r],
  [w 5, .scope, w 6, lp, r, r],
  [w 5, .scope, w 6, .symbol, w 5, r],
  [w 5, .scope, r],
  [.scope, w 4, r],
  [lb, max, r],
  [lb, w 4, r],
  [lb, w 5, .scope, w 6, r],
  [lb, w 5, .scope, w 5, .scope, w 4, r],
  [lb, w 5, .scope, w 6, lp, r, r],
  [lb, w 5, .scope, w 6, .comma, w 5, r],
  named 16 ++ [w 4, r],
  named 16 ++ [w 5, .scope, w 6, r],
  named 16 ++ [w 5, .scope, w 6, lp, r, r]
] ++ labelledWithRuns

/-- Representative spans for `keyAnchorsWith` (issues #210 and #211). -/
def headerSpans : List (List Token) := [
  -- Blood Header { name: "max", value: "limit" } (location 3 only).
  [w 23, lc] ++ named 16 ++ [max, .comma] ++ named 22 ++ [limit, r],
  -- Reversed order: Header { value: "limit", name: "max" }.
  [w 23, lc] ++ named 22 ++ [limit, .comma] ++ named 16 ++ [max, r],
  -- Missing companion: Header { name: "max" }.
  [w 23, lc] ++ named 16 ++ [max, r],
  -- Empty companion: Header { name: "max", value: }.
  [w 23, lc] ++ named 16 ++ [max, .comma] ++ named 22 ++ [r],
  -- Bound constant in Header { name: KEY, value: "limit" }.
  [w 23, lc] ++ named 16 ++ [w 4, .comma] ++ named 22 ++ [limit, r],
  -- Nested Header fields outside depth 0.
  [w 23, lc] ++ named 5 ++ [lc] ++ named 16 ++ [max, .comma] ++ named 22 ++ [limit, r, r],
  -- Header.Get(DEFAULT_PASSCODE_HEADER) (location 2 only).
  [w 20, .scope, w 12, lp, w 4, r],
  -- Header.Get(g.passcodeHeader) (2-part scoped chain, location 2).
  [w 20, .scope, w 12, lp, w 5, .scope, w 6, r],
  -- Header.Get(keel.gate.DEFAULT_PASSCODE_HEADER) (3-part scoped chain, location 2).
  [w 20, .scope, w 12, lp, w 5, .scope, w 5, .scope, w 4, r],
  -- Header.Get(g.passcodeHeader()) (method call, rejected).
  [w 20, .scope, w 12, lp, w 5, .scope, w 6, lp, r, r],
  -- Header.Get(g.passcodeHeader + x) (compound expression, rejected).
  [w 20, .scope, w 12, lp, w 5, .scope, w 6, .symbol, w 5, r],
  -- Header.Get(unbound) (unbound identifier whose id is 1, still rejected).
  [w 20, .scope, w 12, lp, w 1, r],
  -- args[g.passcodeHeader] (record bracket index with scoped const, location 0).
  [w 13, lb, w 5, .scope, w 6, r]
]

def vectors : Vectors := {
  model := "ParamKey"
  leanFile := "ParamKey"
  notes := [
    "Texts, openers and locations are ids; openers 0, 1 and 2 are `(`, `[` and `{`. A literal's `stem` is the id of its text without a final `=`, or null. The `anchors`, `keyAnchors`, and `keyAnchorsWith` cases use the form table given under `forms` in the `accesses` cases.",
    "Shapes include `{\"labelledWith\": {\"label\": n, \"companion\": m}}` (issue #210). Bindings are arrays of `{\"key\": n, \"rhs\": {\"lit\": v} | {\"alias\": target}}` (issue #211)."
  ]
  fns := [
    { lean := "readKey", rust := "read_key",
      cases := ([Shape.argument, .stem, .labelled 16, .record].flatMap fun shape =>
          runs.map fun run =>
            case (Json.mkObj [("shape", shapeJson shape), ("rest", arr (run.map tokenJson))])
              (toJson (readKey shape run))) ++
        ([Shape.labelledWith 16 22, Shape.labelledWith 16 16].flatMap fun shape =>
          labelledWithRuns.map fun run =>
            case (Json.mkObj [("shape", shapeJson shape), ("rest", arr (run.map tokenJson))])
              (toJson (readKey shape run))) },
    { lean := "resolve", rust := "resolve",
      cases := bindingTables.flatMap fun bindings =>
        [1, 2, 4, 6, 7, 8, 9].map fun ident =>
          case (Json.mkObj [
              ("bindings", arr (bindings.map bindingJson)),
              ("ident", toJson ident)
            ])
            (toJson (resolve bindings ident)) },
    { lean := "readKeyWith", rust := "read_key_with",
      cases := [bindingTables[0]!, bindingTables[2]!, bindingTables[6]!, bindingTables[11]!].flatMap fun bindings =>
        [Shape.argument, .labelled 16, .labelledWith 16 22, .record].flatMap fun shape =>
          bindingRuns.map fun run =>
            case (Json.mkObj [
                ("bindings", arr (bindings.map bindingJson)),
                ("shape", shapeJson shape),
                ("rest", arr (run.map tokenJson))
              ])
              (toJson (readKeyWith bindings shape run)) },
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
            anchors forms location name identifier span)) },
    { lean := "keyAnchors", rust := "key_anchors",
      cases := pieces.flatMap fun span => [1, 2].flatMap fun name => [false, true].map fun other =>
        case (Json.mkObj [("name", toJson name), ("other", toJson other), ("tokens", arr (span.map tokenJson))])
          (toJson ([0, 1, 2].map fun location => keyAnchors forms location name other span)) },
    { lean := "keyAnchorsWith", rust := "key_anchors_with",
      cases := [bindingTables[0]!, bindingTables[2]!, bindingTables[6]!, bindingTables[9]!, bindingTables[11]!, bindingTables[13]!].flatMap fun bindings =>
        headerSpans.flatMap fun span => [1, 2].flatMap fun name => [false, true].map fun other =>
          case (Json.mkObj [
              ("bindings", arr (bindings.map bindingJson)),
              ("name", toJson name),
              ("other", toJson other),
              ("tokens", arr (span.map tokenJson))
            ])
            (toJson ([0, 1, 2, 3].map fun location =>
              keyAnchorsWith bindings forms location name other span)) }
  ]
}

/-! The cases the issue and its review are about. In each, `max` is 1 and
`limit` is 2. -/

def says (name : Nat) (span : List Token) : Bool :=
  anchors forms 0 name (span.contains (.word name)) span

-- The code reads `max` into `limit`: only `max` anchors.
example : ([1, 6, 7, 9, 12, 13, 17, 20, 23, 24, 25, 27, 28, 29, 37, 38, 39, 41, 45, 47, 48, 50, 52].map fun i =>
    (says 1 pieces[i]!, says 2 pieces[i]!)) = List.replicate 23 (true, false) := by decide
-- No form reads a key, or the code reads `limit`: `limit` anchors as before.
example : ([3, 4, 5, 8, 10, 11, 14, 15, 16, 18, 19, 21, 22, 40, 44, 46, 49,
      51].map fun i =>
    says 2 pieces[i]!) = List.replicate 18 true := by decide
-- A helper beside a fallback to an older key: both names are read.
def helper : List Token := bind ++ [w 5, lp, w 5, .comma, limit, .comma, w 5, r]
def older : List Token := bind ++ [w 21, .scope, w 12, lp, max, r]
example : says 2 older = false := by decide
example : says 2 (helper ++ [.stop] ++ older) = true := by decide
example : says 1 (helper ++ [.stop] ++ older) = true := by decide
-- Only the fallback itself, `limit = limit or q.Get("max")`.
example : says 2 (bind ++ [w 2, .symbol, w 21, .scope, w 12, lp, max, r]) = true := by decide
-- `limit, err := atoi(q.Get("max"))`.
example : says 2 ([w 2, .comma, w 5, .binder [2, 5], w 5, lp, w 21, .scope, w 12, lp, max, r, r])
    = false := by decide

/-! Issues #210 and #211: Blood `Header { name: ..., value: ... }` and bound
constant/field header names. -/

-- Blood Header struct literals anchor location 3 only (never leak into location 2).
example : ([0, 1, 2, 3].map fun loc => keyAnchorsWith [] forms loc 1 false headerSpans[0]!)
    = [false, false, false, true] := by decide
example : ([0, 1, 2, 3].map fun loc => keyAnchorsWith [] forms loc 1 false headerSpans[1]!)
    = [false, false, false, true] := by decide
-- Missing value, empty value, unbound ident, and nested fields all refuse.
example : ([2, 3, 4, 5].map fun i => keyAnchorsWith [] forms 3 1 false headerSpans[i]!)
    = [false, false, false, false] := by decide
-- Bound const/field identifiers resolve cleanly in location 2 and fail closed on empty/ambiguous/cycles.
example : keyAnchorsWith [(6, .alias 4), (4, .lit 1)] forms 2 1 false headerSpans[7]! = true := by decide
example : keyAnchorsWith [(6, .alias 4), (4, .lit 1)] forms 2 1 false headerSpans[8]! = true := by decide
example : keyAnchorsWith [] forms 2 1 false headerSpans[7]! = false := by decide
example : keyAnchorsWith [(4, .lit 1), (4, .lit 2)] forms 2 1 false headerSpans[6]! = false := by decide
example : keyAnchorsWith [(6, .alias 4), (4, .lit 1), (4, .lit 2)] forms 2 1 false headerSpans[7]! = false := by decide
example : keyAnchorsWith [(4, .alias 6), (6, .alias 4)] forms 2 1 false headerSpans[7]! = false := by decide
-- Method call, compound expression, and unbound identifier whose id equals the target all refuse.
example : ([9, 10, 11].map fun i =>
    keyAnchorsWith [(6, .alias 4), (4, .lit 1)] forms 2 1 false headerSpans[i]!)
    = [false, false, false] := by decide

end Nasca.Oracle.ParamKeyVectors
