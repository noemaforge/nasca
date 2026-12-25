/-
# Oracle vectors for `RouteAnchor.lean`

`anchorMatches` on token spans for every shape in issue #185, on near misses
(another method, a handler named after a method, a concatenated path, nested
groups, two declarations), and on every token sequence of length two or
less as a method call's arguments, after a method, and as later arguments. Both rules (all forms, and the
labelled form used for Python) are evaluated.
-/
import NascaProofs.RouteAnchor
import OracleExport.Gen

namespace Nasca.Oracle.RouteAnchorVectors

open Lean Nasca.RouteAnchor Nasca.Oracle

def optionJson : Option Nat → Json
  | none => Json.null
  | some method => toJson method

def tokenJson : Token → Json
  | .word method => Json.mkObj [("word", optionJson method)]
  | .literal text method =>
    Json.mkObj [("literal", toJson text), ("method", optionJson method)]
  | .label .path => toJson "labelPath"
  | .label .method => toJson "labelMethod"
  | .label .other => toJson "labelOther"
  | .opener => toJson "opener"
  | .closer => toJson "closer"
  | .comma => toJson "comma"
  | .join => toJson "join"
  | .symbol => toJson "symbol"

def path : Token := .literal 1 none
def get : Token := .word (some 1)
def post : Token := .word (some 2)
def name : Token := .word none

def spans : List (List Token) := [
  [],
  [get, path, .comma, .label .other, .literal 2 none],
  [get, .label .path, path],
  [get, path, .join, name],
  [get, .literal 2 none, post, path],
  [name, .join, get, .opener, path, .comma, name, .closer],
  [.symbol, name, .join, get, .opener, .label .path, path, .closer],
  [get, .opener, .label .other, .literal 2 none, .comma, .label .path, path, .closer],
  [get, .opener, .literal 2 none, .comma, path, .closer],
  [post, .opener, path, .comma, get, .closer],
  [post, .opener, path, .comma, .opener, get, .closer, .closer],
  [name, .opener, path, .comma, get, .closer],
  [name, .opener, path, .comma, name, .join, get, .closer],
  [name, .opener, path, .comma, .opener, get, .closer, .closer],
  [name, .opener, path, .comma, .opener, post, .comma, get, .closer, .closer],
  [name, .opener, path, .comma, .opener, name, .join, get, .closer, .closer],
  [.opener, path, .comma, name, .comma, .opener, get, .closer, .closer],
  [name, .opener, path, .comma, .label .method, name, .join, get, .closer],
  [name, .opener, .label .method, name, .join, get, .comma, .label .path, path, .closer],
  [name, .opener, path, .comma, .label .method, .opener, name, .join, post, .comma, name,
    .join, get, .closer, .closer],
  [name, .opener, path, .comma, .label .method, .opener, .literal 3 (some 1), .closer, .closer],
  [name, .opener, path, .comma, .label .method, .literal 3 (some 1), .closer],
  [name, .opener, path, .comma, .label .other, .literal 3 (some 1), .closer],
  [name, .opener, path, .comma, .label .method, get, .join, name, .closer],
  [name, .opener, path, .comma, name, .opener, .label .method, get, .closer, .closer],
  [name, .opener, name, .opener, path, .closer, .comma, .label .method, get, .closer],
  [name, .opener, path, .closer, name, .opener, .label .method, get, .closer],
  [name, .opener, path, .comma, .label .method, get]
]

def alphabet : List Token := [
  get, post, name, path, .literal 2 (some 1), .label .path, .label .method, .opener, .closer,
  .comma, .join
]

def short : List (List Token) :=
  [[]] ++ alphabet.map ([·]) ++ alphabet.flatMap fun a => alphabet.map fun b => [a, b]

def wrapped : List (List Token) :=
  short.flatMap fun body =>
    [[get, .opener] ++ body ++ [.closer], [get] ++ body,
      [name, .opener, path, .comma] ++ body ++ [.closer]]

def vectors : Vectors := {
  model := "RouteAnchor"
  leanFile := "formal/NascaProofs/RouteAnchor.lean"
  notes := ["Tokens are {\"word\": method or null}, {\"literal\": text, \"method\": method or null}, or one of the strings labelPath, labelMethod, labelOther, opener, closer, comma, join, symbol. Methods and literal texts are opaque natural numbers; method 1 and path 1 are the operation sought."]
  fns := [
    { lean := "anchorMatches", rust := "anchor_matches",
      cases := [false, true].flatMap fun labelledOnly =>
        (spans ++ wrapped).map fun tokens =>
          case (Json.mkObj [
              ("labelledOnly", toJson labelledOnly),
              ("method", toJson 1),
              ("path", toJson 1),
              ("tokens", arr (tokens.map tokenJson))
            ]) (toJson (anchorMatches labelledOnly 1 1 tokens)) }
  ]
}

end Nasca.Oracle.RouteAnchorVectors
