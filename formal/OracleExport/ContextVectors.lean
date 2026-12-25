/-
# Oracle vectors for `Context.lean`

Small contracts that vary the number of operations, details, schemas, fields
and flags, including empty ones, with every budget from nothing to more than
the whole view needs. The marker cost used here goes up and down with the
number, so that a view with more lines can be shorter than one with fewer.
-/
import NascaProofs.Context
import OracleExport.Gen

namespace Nasca.Oracle.ContextVectors

open Lean Nasca.Context Nasca.Oracle

def groupJson : Group → Json
  | .details operation => arr [toJson "details", toJson operation]
  | .schemas => toJson "schemas"
  | .fields schema => arr [toJson "fields", toJson schema]
  | .flags => toJson "flags"

def lineJson (line : Line) : Json :=
  Json.mkObj [("cost", toJson line.cost), ("pointer", optNatJson line.pointer)]

def linesJson (lines : List Line) : Json := arr (lines.map lineJson)

def blockJson (block : Block) : Json :=
  Json.mkObj [("head", lineJson block.head), ("lines", linesJson block.lines)]

def contractJson (contract : Contract) : Json :=
  Json.mkObj [("base", toJson contract.base),
    ("operations", arr (contract.operations.map blockJson)),
    ("schemas", arr (contract.schemas.map blockJson)), ("flags", linesJson contract.flags)]

def itemJson (item : Item) : Json :=
  Json.mkObj [("group", groupJson item.group), ("line", lineJson item.line)]

def markerJson (marker : Group × Nat) : Json := arr [groupJson marker.1, toJson marker.2]

/-- The marker cost of the vectors; the Rust replay uses the same. -/
def markerCost (group : Group) (number : Nat) : Nat :=
  (match group with
    | .details _ => 2
    | .schemas => 4
    | .fields _ => 1
    | .flags => 3) + number * number % 5

/-- `lengths` gives the number of lines of each block. Costs and pointers vary
with the position; every third line cites nothing. -/
def blocks (start : Nat) (lengths : List Nat) : List Block :=
  lengths.zipIdx.map fun (length, index) =>
    let line := fun offset =>
      let seed := start + 7 * index + offset
      (⟨1 + seed % 4, if seed % 3 == 0 then none else some (seed % 9)⟩ : Line)
    ⟨line 0, (List.range length).map fun offset => line (offset + 1)⟩

def contracts : List Contract :=
  [[], [0], [2], [1, 3], [3, 0, 2]].flatMap fun operations =>
    [[], [0], [3], [2, 0], [1, 2, 4]].flatMap fun schemas =>
      [0, 1, 3].map fun flags =>
        ⟨2, blocks 1 operations, blocks 5 schemas,
          (List.range flags).map fun index => ⟨index + 2, none⟩⟩

def entries : List Bundle.Entry :=
  [⟨1, 0, some 10⟩, ⟨2, 1, none⟩, ⟨2, 0, some 21⟩, ⟨4, 2, some 40⟩, ⟨4, 0, some 41⟩, ⟨5, 0, some 50⟩,
    ⟨7, 3, some 70⟩, ⟨8, 0, some 80⟩]

def entryJson (entry : Bundle.Entry) : Json :=
  Json.mkObj [("pointer", toJson entry.pointer), ("grade", toJson entry.grade),
    ("citation", optNatJson entry.citation)]

def counts (contract : Contract) : List Nat := List.range ((items contract).length + 1)

def budgets (contract : Contract) : List Nat :=
  List.range ((counts contract).foldl (fun most count => max most (cost markerCost contract count)) 0 + 2)

def vectors : Vectors := {
  model := "Context"
  leanFile := "formal/NascaProofs/Context.lean"
  notes := ["Costs, pointers, grades and citations are opaque natural numbers. A marker is [group, number]. The marker cost is 2 for details, 4 for schemas, 1 for fields and 3 for flags, plus number * number % 5. A null plan is a refused budget."]
  fns := [
    { lean := "items", rust := "items",
      cases := contracts.map fun contract =>
        case (contractJson contract) (arr ((items contract).map itemJson)) },
    { lean := "markers", rust := "markers",
      cases := contracts.flatMap fun contract => (counts contract).map fun count =>
        case (Json.mkObj [("contract", contractJson contract), ("count", toJson count)])
          (arr ((markers contract count).map markerJson)) },
    { lean := "cost", rust := "cost",
      cases := contracts.flatMap fun contract => (counts contract).map fun count =>
        case (Json.mkObj [("contract", contractJson contract), ("count", toJson count)])
          (toJson (cost markerCost contract count)) },
    { lean := "plan", rust := "plan",
      cases := contracts.flatMap fun contract => (budgets contract).map fun budget =>
        case (Json.mkObj [("contract", contractJson contract), ("budget", toJson budget)])
          (optNatJson (plan markerCost budget contract)) },
    { lean := "smallest", rust := "smallest",
      cases := contracts.map fun contract =>
        case (contractJson contract) (toJson (smallest markerCost contract)) },
    { lean := "citations", rust := "citations",
      cases := contracts.flatMap fun contract => (counts contract).map fun count =>
        case (Json.mkObj [("contract", contractJson contract),
          ("entries", arr (entries.map entryJson)), ("count", toJson count)])
          (arr ((citations contract entries count).map fun (pointer, citation) =>
            arr [toJson pointer, toJson citation])) }
  ]
}

end Nasca.Oracle.ContextVectors
