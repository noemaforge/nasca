/-
# Oracle vectors for `Brief.lean`

Cyclic and acyclic reference closure, checklist identity, and manifest scope.
-/
import NascaProofs.Brief
import OracleExport.Gen

namespace Nasca.Oracle.BriefVectors

open Lean Nasca.Brief Nasca.Oracle

def natListJson (values : List Nat) : Json := arr (values.map toJson)

def edgeJson (edge : Nat × Nat) : Json := arr [toJson edge.1, toJson edge.2]

def edgesJson (edges : List (Nat × Nat)) : Json := arr (edges.map edgeJson)

def closureCases : List (List Nat × List (Nat × Nat)) := [
  ([], []),
  ([0], []),
  ([0], [(0, 0)]),
  ([0], [(0, 1), (1, 2), (2, 0), (2, 3)]),
  ([4], [(0, 1), (4, 4)]),
  ([0, 4], [(0, 1), (1, 2), (2, 0), (4, 5), (5, 4)]),
  ([2, 0, 2], [(0, 1), (1, 2), (2, 3), (3, 1)])
]

def scopeCases : List (List Nat × Nat) := [
  ([], 0),
  ([0], 0),
  ([0], 1),
  ([1, 3, 5], 3),
  ([1, 3, 5], 4),
  ([2, 0, 2], 2)
]

def vectors : Vectors := {
  model := "Brief"
  leanFile := "Brief"
  notes := [
    encodingNote,
    "closure input: {\"roots\": [Nat], \"edges\": [[source, target]]}; output: sorted duplicate-free reachable ids.",
    "checklist input/output: an opaque Nat fingerprint view; identity proves checklist equals the per-operation view.",
    "manifestContains input: {\"scope\": [Nat], \"operation\": Nat}; output: Bool membership."
  ]
  fns := [
    { lean := "closure", rust := "reference_closure",
      cases := closureCases.map fun (roots, edges) =>
        case (Json.mkObj [("roots", natListJson roots), ("edges", edgesJson edges)])
          (natListJson (closure roots edges 32)) },
    { lean := "checklist", rust := "acceptance_checklist",
      cases := [0, 1, 42, 999].map fun view =>
        case (toJson view) (toJson (checklist view)) },
    { lean := "manifestContains", rust := "manifest_contains",
      cases := scopeCases.map fun (scope, operation) =>
        case (Json.mkObj [("scope", natListJson scope), ("operation", toJson operation)])
          (toJson (manifestContains scope operation)) }
  ]
}

end Nasca.Oracle.BriefVectors
