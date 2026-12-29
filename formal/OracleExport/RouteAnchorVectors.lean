/-
# Oracle vectors for `RouteAnchor.lean`

`anchorMatches` on token spans for every shape in issue #185, on near misses
(another method, a handler named after a method, a concatenated path, nested
groups, two declarations), on lists of paths, on the enum form of issue #191, and on every token sequence of length two or
less as a method call's arguments, after a method, as later arguments, before a
method call, after the path of a call on a value, and after the path of the enum
form. Both rules (all forms, and the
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
  | .opener false => toJson "opener"
  | .opener true => toJson "openerBrace"
  | .closer => toJson "closer"
  | .comma => toJson "comma"
  | .join => toJson "join"
  | .scope => toJson "scope"
  | .decorator => toJson "decorator"
  | .block => toJson "block"
  | .arrow => toJson "arrow"
  | .httpMethods => toJson "httpMethods"
  | .keyword => toJson "keyword"
  | .symbol => toJson "symbol"

def path : Token := .literal 1 none
def get : Token := .word (some 1)
def post : Token := .word (some 2)
def name : Token := .word none
def opener : Token := .opener false
def brace : Token := .opener true

def spans : List (List Token) := [
  [],
  [get, path, .comma, .label .other, .literal 2 none],
  [get, .label .path, path],
  [get, path, .join, name],
  [get, .literal 2 none, post, path],
  [name, .scope, get, opener, path, .comma, name, .closer],
  [.decorator, name, .scope, get, opener, .label .path, path, .closer],
  [get, opener, .label .other, .literal 2 none, .comma, .label .path, path, .closer],
  [get, opener, .literal 2 none, .comma, path, .closer],
  [post, opener, path, .comma, get, .closer],
  [post, opener, path, .comma, opener, get, .closer, .closer],
  [name, opener, path, .comma, get, .closer],
  [name, opener, path, .comma, name, .scope, get, .closer],
  [name, opener, path, .comma, opener, get, .closer, .closer],
  [name, opener, path, .comma, opener, post, .comma, get, .closer, .closer],
  [name, opener, path, .comma, opener, name, .scope, get, .closer, .closer],
  [opener, path, .comma, name, .comma, opener, get, .closer, .closer],
  [name, opener, path, .comma, .label .method, name, .scope, get, .closer],
  [name, opener, .label .method, name, .scope, get, .comma, .label .path, path, .closer],
  [name, opener, path, .comma, .label .method, opener, name, .scope, post, .comma, name,
    .scope, get, .closer, .closer],
  [name, opener, path, .comma, .label .method, opener, .literal 3 (some 1), .closer, .closer],
  [name, opener, path, .comma, .label .method, .literal 3 (some 1), .closer],
  [name, opener, path, .comma, .label .other, .literal 3 (some 1), .closer],
  [name, opener, path, .comma, .label .method, get, .join, name, .closer],
  [name, opener, path, .comma, name, opener, .label .method, get, .closer, .closer],
  [name, opener, name, opener, path, .closer, .comma, .label .method, get, .closer],
  [name, opener, path, .closer, name, opener, .label .method, get, .closer],
  [name, opener, path, .comma, .label .method, get],
  -- Calls on a value, and the signs that they declare a route.
  [name, .scope, get, path],
  [name, .scope, get, path, .comma],
  [name, .scope, get, path, .comma, name],
  [name, .scope, get, path, brace],
  [name, .scope, get, path, opener],
  [.keyword, name, .scope, get, path, brace],
  [.keyword, name, .scope, get, path, opener],
  [name, .scope, get, opener, path, .comma, .closer],
  [name, .scope, get, opener, path, .closer, .scope, name, opener, name, .closer],
  [name, .scope, get, opener, path, .closer, .closer, brace],
  [.keyword, name, .scope, get, opener, path, .closer, brace],
  [.keyword, name, brace, name, .scope, get, opener, path, .closer, brace],
  [.keyword, name, .block, name, .scope, get, opener, path, .closer, .block],
  [.decorator, opener, name, .scope, get, opener, path, .closer, .closer],
  [.decorator, opener, name, .closer, name, .scope, get, opener, path, .closer],
  [.decorator, name, name, .scope, get, opener, path, .closer],
  [opener, name, .scope, get, opener, path, .closer, .closer],
  [.label .other, get, opener, path, .closer],
  [.label .other, get, opener, path, .comma, name, .closer],
  [.join, get, path],
  [.keyword, get, opener, path, .closer],
  [name, .scope, get, opener, .label .other, name, .comma, .label .path, path, .closer],
  -- A label after an argument without one.
  [get, opener, .label .other, name, .comma, name, .comma, .label .path, path, .closer],
  [get, opener, .label .other, name, .label .path, path, .closer],
  [get, opener, .label .path, .literal 2 none, .comma, .label .path, path, .closer],
  -- Method values that are more than a name.
  [name, opener, path, .comma, .label .method, .symbol, get, .closer],
  [name, opener, path, .comma, .label .method, post, .join, .join, get, .closer],
  [name, opener, path, .comma, .label .method, .scope, get, .closer],
  [name, opener, path, .comma, .label .method, name, .literal 3 (some 1), .closer],
  [name, opener, path, .comma, .label .method, name, .scope, .literal 3 (some 1), .closer],
  [name, opener, path, .comma, .label .method, opener, get, .closer, .comma, name, .closer],
  [name, opener, path, .comma, .label .method, opener, get, .closer, .symbol, opener, get,
    .closer, .closer],
  [name, opener, path, .comma, .label .method, opener, get, .comma, opener, post, .closer,
    .closer, .keyword, name, .closer],
  [name, opener, path, .comma, opener, get, .closer, .scope, name, .closer],
  -- A list of paths.
  [.decorator, get, opener, brace, path, .closer, .closer],
  [.decorator, get, opener, brace, .literal 2 none, .comma, path, .closer, .closer],
  [.decorator, get, opener, brace, path, .comma, .literal 2 none, .comma, .closer, .closer],
  [.decorator, get, opener, brace, .literal 2 none, .closer, .closer],
  [.decorator, get, opener, brace, .closer, .closer],
  [.decorator, get, opener, .label .path, opener, path, .closer, .comma, .label .other, opener,
    .literal 2 none, .closer, .closer],
  [.decorator, name, opener, .label .path, brace, path, .closer, .comma, .label .method, get,
    .closer],
  [.decorator, name, opener, brace, path, .closer, .comma, .label .method, brace, get, .closer,
    .closer],
  [.decorator, get, opener, .label .other, brace, path, .closer, .closer],
  [.decorator, get, opener, name, .comma, brace, path, .closer, .closer],
  [.decorator, get, opener, .literal 2 none, .comma, brace, path, .closer, .closer],
  [.decorator, get, opener, brace, path, .join, name, .closer, .closer],
  [.decorator, get, opener, brace, name, .comma, path, .closer, .closer],
  [.decorator, get, opener, brace, path, .comma, name, .closer, .closer],
  [.decorator, get, opener, brace, brace, path, .closer, .closer, .closer],
  [.decorator, get, opener, brace, path, .closer, .join, name, .closer],
  [.decorator, get, opener, brace, path, .closer, opener, name, .closer, .closer],
  [.decorator, get, opener, brace, path, .label .path, path, .closer, .closer],
  [name, .scope, get, opener, opener, path, .closer, .closer],
  [name, .scope, get, opener, opener, path, .closer, .comma, name, .closer],
  [get, opener, path],
  [get, brace, path, .closer],
  -- The method as an enum case before the path.
  [name, .scope, name, opener, .scope, get, .comma, path, .comma, name, .closer],
  [name, .scope, name, opener, .scope, get, .comma, path, .comma, .literal 2 none, .closer],
  [name, .scope, name, opener, .scope, get, .comma, path, .comma, .literal 2 none, .closer, brace,
    .closer],
  [name, .scope, name, opener, .scope, get, .comma, path, .comma, name, .comma, .literal 2 none,
    .closer],
  [name, .scope, name, opener, .scope, get, .comma, path, .closer, brace, .closer],
  [name, .scope, name, opener, .scope, get, .comma, path, .closer, .block],
  [.keyword, name, opener, .scope, get, .comma, path, .closer, brace, .closer],
  [name, .scope, name, opener, .scope, get, .comma, path, .closer],
  [name, .scope, name, opener, .scope, get, .comma, path, .comma, .closer],
  [name, opener, .scope, post, .comma, path, .comma, name, .closer],
  [name, opener, .scope, get, .comma, .literal 2 none, .comma, path, .closer],
  [name, opener, .scope, get, .comma, path, .join, name, .comma, name, .closer],
  [name, opener, name, .scope, get, .comma, path, .comma, name, .closer],
  [name, opener, get, .comma, path, .comma, name, .closer],
  [name, opener, .scope, get, path, .comma, name, .closer],
  [name, opener, .scope, get, opener, .closer, .comma, path, .comma, name, .closer],
  [name, opener, .scope, .literal 3 (some 1), .comma, path, .comma, name, .closer],
  [post, opener, .scope, get, .comma, path, .comma, name, .closer],
  [post, opener, .scope, post, .comma, path, .comma, name, .closer],
  [name, opener, name, .comma, .scope, get, .comma, path, .comma, name, .closer],
  [opener, .scope, get, .comma, path, .comma, name, .closer]
]

def alphabet : List Token := [
  get, post, name, path, .literal 2 (some 1), .label .path, .label .method, .label .other, opener,
  brace, .closer, .comma, .join, .scope, .decorator, .block, .keyword, .symbol
]

def short : List (List Token) :=
  [[]] ++ alphabet.map ([·]) ++ alphabet.flatMap fun a => alphabet.map fun b => [a, b]

def wrapped : List (List Token) :=
  short.flatMap fun body =>
    [[get, opener] ++ body ++ [.closer], [get] ++ body,
      [name, opener, path, .comma] ++ body ++ [.closer],
      body ++ [get, opener, path, .closer],
      [name, .scope, get, opener, path] ++ body,
      [name, opener, .scope, get, .comma, path] ++ body ++ [.closer]]

def exportTokenJson : ExportToken → Json
  | .exportKw => toJson "exportKw"
  | .asyncKw => toJson "asyncKw"
  | .functionKw => toJson "functionKw"
  | .varDecl => toJson "varDecl"
  | .asKw => toJson "asKw"
  | .word method => Json.mkObj [("word", optionJson method)]
  | .opener => toJson "opener"
  | .closer => toJson "closer"
  | .braceOpen => toJson "braceOpen"
  | .braceClose => toJson "braceClose"
  | .assign => toJson "assign"
  | .comma => toJson "comma"
  | .colon => toJson "colon"
  | .semi => toJson "semi"
  | .dot => toJson "dot"
  | .other => toJson "other"

def segmentJson : Option Nat → Json
  | none => Json.null
  | some s => toJson s

def gleamCases : List (Nat × List (Option Nat) × List Token) := [
  (1, [some 1], [get, .comma, opener, path, .closer, .arrow, name]),
  (2, [some 1], [opener, path, .closer, .comma, post, .arrow, name]),
  (1, [some 1, none], [name, .scope, get, .comma, opener, path, .comma, name, .closer, .arrow, name]),
  (1, [some 1], [name, .scope, get, .comma, opener, path, .closer, .arrow]),
  (1, [some 1], [name, .scope, get, .comma, opener, path, .comma, .closer, .arrow]),
  (1, [], [get, .comma, opener, .closer, .arrow, name]),
  (1, [none], [opener, name, .closer, .comma, get, .arrow]),
  (1, [none], [opener, name, .comma, .closer, .comma, get, .arrow]),
  (2, [some 1], [get, .comma, opener, path, .closer, .arrow]),
  (1, [some 2], [get, .comma, opener, path, .closer, .arrow]),
  (1, [some 1], [get, .comma, opener, path, .closer, name]),
  (1, [some 1], [get, .comma, opener, path, .comma, name, .closer, .arrow]),
  (1, [some 1, none], [get, .comma, opener, path, .comma, .literal 2 none, .closer, .arrow]),
  (1, [some 1], [get, .comma, opener, path, .join, name, .closer, .arrow]),
  (1, [some 1, none], [get, .comma, opener, path, .comma, .scope, .scope, name, .closer, .arrow]),
  (1, [some 1], [.label .other, get, .comma, opener, path, .closer, .arrow]),
  (1, [some 1], [name, .scope, name, .scope, get, .comma, opener, path, .closer, .arrow])
]

def nextjsCases : List (Nat × List ExportToken) := [
  (1, [.exportKw, .asyncKw, .functionKw, .word (some 1), .opener, .closer, .braceOpen, .braceClose]),
  (1, [.exportKw, .functionKw, .word (some 1), .opener, .closer]),
  (2, [.exportKw, .varDecl, .word (some 2), .assign, .other]),
  (2, [.exportKw, .varDecl, .word (some 2), .colon, .word none, .assign, .other]),
  (2, [.exportKw, .varDecl, .word (some 2), .colon, .opener, .word none, .closer, .other, .assign, .other]),
  (2, [.exportKw, .varDecl, .word (some 2), .colon, .word none]),
  (1, [.exportKw, .braceOpen, .word none, .asKw, .word (some 1), .braceClose]),
  (1, [.exportKw, .braceOpen, .word none, .asKw, .word (some 1), .comma, .braceClose]),
  (1, [.exportKw, .braceOpen, .word (some 2), .comma, .word (some 1), .braceClose]),
  (1, [.exportKw, .braceOpen, .word (some 1), .asKw, .word none, .braceClose]),
  (1, [.word none, .dot, .exportKw, .functionKw, .word (some 1), .opener, .closer]),
  (1, [.exportKw, .varDecl, .word (some 1), .colon, .word none, .semi, .word none, .assign, .other]),
  (1, [.functionKw, .word (some 1), .opener, .closer]),
  (2, [.varDecl, .word (some 2), .assign, .other]),
  (1, [.braceOpen, .exportKw, .asyncKw, .functionKw, .word (some 1), .opener, .closer, .braceClose]),
  (1, [.exportKw, .asyncKw, .functionKw, .word (some 2), .opener, .closer])
]

def djangoCases : List (Nat × Nat × List Token) := [
  (1, 1, [name, opener, path, .comma, get, opener, name, .closer, .closer]),
  (2, 1, [name, opener, path, .comma, post, opener, name, .closer, .closer]),
  (2, 1, [name, opener, path, .comma, .httpMethods, opener, opener, .literal 3 (some 1), .comma, .literal 4 (some 2), .closer, .closer, opener, name, .closer, .closer]),
  (1, 1, [name, opener, path, .comma, name, opener, opener, .literal 3 (some 1), .closer, .closer, opener, name, .closer, .closer]),
  (1, 1, [name, opener, path, .comma, .httpMethods, opener, opener, .literal 3 (some 1), .closer, .closer, .closer]),
  (1, 1, [name, opener, .literal 2 none, .comma, name, opener, name, opener, path, .comma, get, opener, name, .closer, .closer, .closer, .closer]),
  (1, 1, [name, opener, path, .comma, name, .scope, name, .closer]),
  (2, 1, [name, opener, path, .comma, get, opener, name, .closer, .closer]),
  (1, 1, [name, opener, path, .comma, name, .comma, .label .other, .literal 3 (some 1), .closer]),
  (1, 1, [name, opener, .literal 2 none, .comma, get, opener, name, .closer, .closer]),
  (1, 1, [name, opener, .label .path, path, .comma, get, opener, name, .closer, .closer])
]

def vectors : Vectors := {
  model := "RouteAnchor"
  leanFile := "RouteAnchor"
  notes := ["Tokens are {\"word\": method or null}, {\"literal\": text, \"method\": method or null}, or one of the strings labelPath, labelMethod, labelOther, opener, openerBrace, closer, comma, join, scope, decorator, block, arrow, keyword, symbol. Methods and literal texts are opaque natural numbers; method 1 and path 1 are the operation sought."]
  fns := [
    { lean := "anchorMatches", rust := "anchor_matches",
      cases := [false, true].flatMap fun labelledOnly =>
        (spans ++ wrapped).map fun tokens =>
          case (Json.mkObj [
              ("labelledOnly", toJson labelledOnly),
              ("method", toJson 1),
              ("path", toJson 1),
              ("tokens", arr (tokens.map tokenJson))
            ]) (toJson (anchorMatches labelledOnly 1 1 tokens)) },
    { lean := "segmentAnchorMatches", rust := "segment_anchor_matches",
      cases := gleamCases.map fun (method, segs, tokens) =>
        case (Json.mkObj [
            ("method", toJson method),
            ("segments", arr (segs.map segmentJson)),
            ("tokens", arr (tokens.map tokenJson))
          ]) (toJson (segmentAnchorMatches method segs tokens)) },
    { lean := "nextjsExportMatches", rust := "nextjs_export_matches",
      cases := nextjsCases.map fun (method, tokens) =>
        case (Json.mkObj [
            ("method", toJson method),
            ("tokens", arr (tokens.map exportTokenJson))
          ]) (toJson (nextjsExportMatches method tokens)) },
    { lean := "djangoInlineMatches", rust := "django_inline_matches",
      cases := djangoCases.map fun (method, pathId, tokens) =>
        case (Json.mkObj [
            ("method", toJson method),
            ("path", toJson pathId),
            ("tokens", arr (tokens.map tokenJson))
          ]) (toJson (djangoInlineMatches method pathId tokens)) }
  ]
}

end Nasca.Oracle.RouteAnchorVectors
