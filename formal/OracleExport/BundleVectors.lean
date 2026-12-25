/-
# Oracle vectors for `Bundle.lean`

Every pairing of the element lists and the entry lists below: complete and
incomplete evidence, optional elements, uncited entries, orphaned evidence,
duplicate pointers, and elements of two operations and of none.
-/
import NascaProofs.Bundle
import OracleExport.Gen

namespace Nasca.Oracle.BundleVectors

open Lean Nasca.Bundle Nasca.Oracle

def optionJson : Option Nat → Json
  | none => Json.null
  | some value => toJson value

def elementJson (element : Element) : Json :=
  Json.mkObj [("pointer", toJson element.pointer), ("owner", optionJson element.owner),
    ("required", toJson element.required)]

def entryJson (entry : Entry) : Json :=
  Json.mkObj [("pointer", toJson entry.pointer), ("grade", toJson entry.grade),
    ("citation", optionJson entry.citation)]

def rowJson (row : Row) : Json :=
  Json.mkObj [("pointer", toJson row.pointer), ("owner", optionJson row.owner),
    ("grade", toJson row.grade), ("citation", optionJson row.citation)]

def mapJson : Option (List Row) → Json
  | none => Json.null
  | some rows => arr (rows.map rowJson)

def elementLists : List (List Element) := [
  [],
  [⟨1, some 1, true⟩],
  [⟨1, some 1, false⟩],
  [⟨3, none, true⟩],
  [⟨1, some 1, true⟩, ⟨2, some 1, true⟩],
  [⟨1, some 1, true⟩, ⟨2, some 2, true⟩],
  [⟨1, some 1, true⟩, ⟨2, some 1, false⟩, ⟨3, none, true⟩],
  [⟨2, some 2, true⟩, ⟨1, some 1, true⟩, ⟨3, none, false⟩],
  [⟨1, some 1, true⟩, ⟨1, some 2, false⟩]
]

def entryLists : List (List Entry) := [
  [],
  [⟨1, 1, some 7⟩],
  [⟨1, 3, none⟩],
  [⟨2, 1, some 8⟩],
  [⟨3, 2, some 9⟩],
  [⟨1, 1, some 7⟩, ⟨2, 2, some 8⟩],
  [⟨2, 2, some 8⟩, ⟨1, 1, some 7⟩],
  [⟨1, 1, some 7⟩, ⟨3, 2, some 9⟩],
  [⟨1, 1, some 7⟩, ⟨2, 3, none⟩, ⟨3, 2, some 9⟩],
  [⟨1, 1, some 7⟩, ⟨1, 2, some 8⟩],
  [⟨1, 1, some 7⟩, ⟨4, 1, some 7⟩]
]

def pairs (f : List Element → List Entry → Json) : List Json :=
  elementLists.flatMap fun elements => entryLists.map fun entries =>
    case (Json.mkObj [("elements", arr (elements.map elementJson)),
      ("entries", arr (entries.map entryJson))]) (f elements entries)

def vectors : Vectors := {
  model := "Bundle"
  leanFile := "formal/NascaProofs/Bundle.lean"
  notes := ["Pointers, operations, grades and citations are opaque natural numbers. A null owner is a shared component, a null citation an uncited entry, and a null source map a refused export."]
  fns := [
    { lean := "gaps", rust := "gaps",
      cases := pairs fun elements entries => toJson (gaps elements entries) },
    { lean := "orphans", rust := "orphans",
      cases := pairs fun elements entries => toJson (orphans elements entries) },
    { lean := "sourceMap", rust := "source_map",
      cases := pairs fun elements entries => mapJson (sourceMap elements entries) },
    { lean := "operationPointers", rust := "operation_pointers",
      cases := [1, 2, 3].flatMap fun operation =>
        (elementLists.flatMap fun elements => entryLists.map (rows elements)).map fun map =>
          case (Json.mkObj [("operation", toJson operation), ("map", arr (map.map rowJson))])
            (toJson (operationPointers operation map)) }
  ]
}

end Nasca.Oracle.BundleVectors
