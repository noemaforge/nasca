/-
# Oracle vectors for `SchemaInline.lean`

`align` and `replaced` for every pair of small schemas (inline, a reference, a
reference to a reference, a dangling reference, other fields in another order)
against twelve pairs of declarations, some of them recursive, with little fuel and
with enough. One case holds the answers for every pair of its `schemas`. `alignContracts` for every pair of small contracts built from
the same parts.
-/
import NascaProofs.SchemaInline
import OracleExport.Gen

namespace Nasca.Oracle.SchemaInlineVectors

open Lean Nasca.SchemaInline Nasca.Oracle

partial def schemaJson : Schema → Json
  | .ref name => Json.mkObj [("ref", toJson name)]
  | .node label fields => Json.mkObj [("label", toJson label),
      ("fields", arr (fields.map fun field => arr [toJson field.1, schemaJson field.2]))]

def fieldsJson (fields : Fields) : Json :=
  arr (fields.map fun field => arr [toJson field.1, schemaJson field.2])

def contractJson (contract : Contract) : Json :=
  Json.mkObj [("declared", fieldsJson contract.declared), ("uses", fieldsJson contract.uses)]

def pairJson {α : Type} (toJ : α → Json) : Option (α × α) → Json
  | none => Json.null
  | some pair => arr [toJ pair.1, toJ pair.2]

def namesJson (names : List (Bool × Nat)) : Json :=
  arr (names.map fun name => arr [toJson name.1, toJson name.2])

def leaf (label : Nat) : Schema := .node label []

/-- Schema 1 is flat, 2 refers to it, 3 is recursive, 4 is a reference, and
nothing declares 9. -/
def flat : Schema := .node 1 [(1, leaf 2)]
def outer : Schema := .node 1 [(1, .ref 1), (2, leaf 3)]
def recursive : Schema := .node 1 [(1, .ref 3)]

def schemas : List Schema := [
  .ref 1, .ref 2, .ref 3, .ref 4, .ref 9,
  leaf 2, leaf 3, flat, outer,
  .node 1 [(1, leaf 3)],
  .node 1 [(1, flat), (2, leaf 3)],
  .node 1 [(2, leaf 3), (1, .ref 1)],
  .node 1 [(1, flat)],
  .node 1 [(2, leaf 3)],
  .node 1 [(1, .node 1 [(1, .node 1 [(1, .ref 3)])])],
  .node 4 [(1, .ref 1), (3, leaf 2)]
]

def declarations : List Fields := [
  [],
  [(1, flat)],
  [(1, flat), (2, outer), (3, recursive), (4, .ref 1)],
  [(1, .node 1 [(1, leaf 3)]), (4, .ref 2)],
  [(4, .ref 1), (3, .node 1 [(1, .node 1 [(1, .ref 3)])])],
  [(2, .node 1 [(1, flat), (2, leaf 3)]), (4, flat)],
  [(4, flat)]
]

/-- The pairs of declarations that `align` runs on, by position. -/
def declarationPairs : List (Nat × Nat) :=
  [(0, 0), (1, 0), (2, 0), (0, 2), (2, 2), (2, 3), (3, 2), (2, 4), (4, 2), (1, 3),
    (2, 5), (5, 2)]

def contracts : List Contract :=
  declarations.flatMap fun declared =>
    [[], [(1, .ref 1)], [(1, .ref 2), (2, .ref 1)],
      [(1, .node 1 [(1, flat), (2, leaf 3)]), (2, flat)], [(2, .ref 3)], [(1, .ref 4)],
      [(1, flat), (2, .ref 1)]].map fun uses => ⟨declared, uses⟩

def vectors : Vectors := {
  model := "SchemaInline"
  leanFile := "formal/NascaProofs/SchemaInline.lean"
  notes := ["A schema is {\"ref\": name} or {\"label\": label, \"fields\": [[key, schema], ...]}. Names, labels and keys are opaque natural numbers. An alignment is a pair, or null when it gives up. In a list of replaced references `false` marks the original."]
  fns := [
    { lean := "align", rust := "align",
      cases := declarationPairs.flatMap fun (from_, to_) => [1, 6].map fun fuel =>
        case (Json.mkObj [("from", fieldsJson declarations[from_]!),
            ("to", fieldsJson declarations[to_]!), ("fuel", toJson fuel),
            ("schemas", arr (schemas.map schemaJson))])
          (arr (schemas.map fun a => arr (schemas.map fun b =>
            pairJson schemaJson (align declarations[from_]! declarations[to_]! fuel a b)))) },
    { lean := "replaced", rust := "replaced",
      cases := declarationPairs.flatMap fun (from_, to_) => [1, 6].map fun fuel =>
        case (Json.mkObj [("from", fieldsJson declarations[from_]!),
            ("to", fieldsJson declarations[to_]!), ("fuel", toJson fuel),
            ("schemas", arr (schemas.map schemaJson))])
          (arr (schemas.map fun a => arr (schemas.map fun b =>
            namesJson (replaced declarations[from_]! declarations[to_]! fuel a b)))) },
    { lean := "alignContracts", rust := "align_contracts",
      cases := contracts.flatMap fun a => contracts.flatMap fun b => [[], [1, 3]].map fun mentions =>
        case (Json.mkObj [("fuel", toJson 6), ("mentions", toJson mentions), ("a", contractJson a), ("b", contractJson b)])
          (pairJson contractJson (alignContracts 6 mentions a b)) }
  ]
}

end Nasca.Oracle.SchemaInlineVectors
