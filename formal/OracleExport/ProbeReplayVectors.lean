/-
# Oracle vectors for `ProbeReplay.lean`

Plans of zero, one and two steps against four contracts, covering identical and
parameter paths, a competing literal path, another method, statuses by code,
class and default, undeclared parameters and bodies; and every pairing of the
runs below, which include attempts without an answer.
-/
import NascaProofs.ProbeReplay
import OracleExport.Gen

namespace Nasca.Oracle.ProbeReplayVectors

open Lean Nasca.ProbeReplay Nasca.Oracle

def segmentJson : Segment → Json
  | .hole => Json.null
  | .literal text => toJson text

def pathJson (path : List Segment) : Json := arr (path.map segmentJson)

def operationJson (op : Operation) : Json :=
  Json.mkObj [("method", toJson op.method), ("path", pathJson op.path),
    ("params", toJson op.params), ("statuses", toJson op.statuses),
    ("classes", toJson op.classes), ("hasDefault", toJson op.hasDefault),
    ("hasBody", toJson op.hasBody)]

def stepJson (step : Step) : Json :=
  Json.mkObj [("method", toJson step.method), ("path", pathJson step.path),
    ("params", toJson step.params), ("statuses", toJson step.statuses),
    ("hasBody", toJson step.hasBody)]

def problemJson : Nat × Problem → Json
  | (index, .noOperation) => Json.mkObj [("step", toJson index), ("problem", toJson "noOperation")]
  | (index, .undeclaredParam name) => Json.mkObj [("step", toJson index),
      ("problem", toJson "undeclaredParam"), ("value", toJson name)]
  | (index, .undeclaredStatus status) => Json.mkObj [("step", toJson index),
      ("problem", toJson "undeclaredStatus"), ("value", toJson status)]
  | (index, .undeclaredBody) =>
    Json.mkObj [("step", toJson index), ("problem", toJson "undeclaredBody")]

def agreementJson : Agreement → Json
  | .agreement => toJson "agreement"
  | .mismatch => toJson "mismatch"
  | .originalOnly => toJson "original_only"
  | .portOnly => toJson "port_only"
  | .unobserved => toJson "unobserved"

def list : Operation := ⟨1, [.literal 1], [5], [200], [], false, false⟩
def create : Operation := ⟨2, [.literal 1], [], [201], [4], false, true⟩
def item : Operation := ⟨1, [.literal 1, .hole], [], [200, 404], [], false, false⟩
def search : Operation := ⟨1, [.literal 1, .literal 2], [6], [200], [], true, false⟩

def contracts : List (List Operation) := [[], [list, create], [item, search], [search, item, list]]

def steps : List Step := [
  ⟨1, [.literal 1], [], [200], false⟩,
  ⟨1, [.literal 1], [5, 6], [200, 500], false⟩,
  ⟨2, [.literal 1], [], [201, 404], true⟩,
  ⟨1, [.literal 1], [], [200], true⟩,
  ⟨1, [.literal 1, .hole], [], [200], false⟩,
  ⟨1, [.literal 1, .literal 2], [6], [200, 418], false⟩,
  ⟨1, [.literal 1, .literal 3], [6], [404, 500], false⟩,
  ⟨2, [.literal 1, .hole], [], [200], false⟩,
  ⟨1, [.hole], [], [200], false⟩,
  ⟨1, [], [], [], false⟩
]

def plans : List (List Step) :=
  [[]] ++ steps.map ([·]) ++ steps.flatMap fun a => steps.map fun b => [a, b]

def runs : List Run := [
  [], [(1, some 1)], [(1, some 2)], [(2, some 1)], [(1, some 1), (1, some 2)],
  [(1, some 2), (1, some 1), (1, some 1)], [(1, some 1), (2, some 2), (3, some 3)],
  [(3, some 3), (2, some 1)], [(1, none)], [(1, none), (1, some 1)],
  [(1, none), (2, some 1), (3, none)]
]

def pairJson : Nat × Option Nat → Json
  | (key, seen) => arr [toJson key, match seen with | none => Json.null | some value => toJson value]

def seen : List (List Nat) := [[], [1], [2], [1, 2], [2, 1], [1, 1], [1, 2, 3]]

def vectors : Vectors := {
  model := "ProbeReplay"
  leanFile := "formal/NascaProofs/ProbeReplay.lean"
  notes := ["A path segment is null for a variable or parameter and a natural number for a literal. Runs are [element, observation] pairs; a null observation is an attempt without an answer. Compared rows are listed in ascending element order; the model keeps first-seen order, which the Rust does not promise."]
  fns := [
    { lean := "planProblems", rust := "plan_problems",
      cases := contracts.flatMap fun operations => plans.map fun plan =>
        case (Json.mkObj [("operations", arr (operations.map operationJson)),
          ("steps", arr (plan.map stepJson))])
          (arr ((planProblems operations plan).map problemJson)) },
    { lean := "classify", rust := "classify",
      cases := seen.flatMap fun original => seen.map fun port =>
        case (Json.mkObj [("original", toJson original), ("port", toJson port)])
          (agreementJson (classify original port)) },
    { lean := "compare", rust := "compare",
      cases := runs.flatMap fun original => runs.map fun port =>
        case (Json.mkObj [
            ("original", arr (original.map pairJson)),
            ("port", arr (port.map pairJson))])
          (arr ([1, 2, 3].filterMap fun key =>
            ((compare original port).find? (·.1 == key)).map fun (_, result) =>
              Json.mkObj [("element", toJson key), ("result", agreementJson result)])) }
  ]
}

end Nasca.Oracle.ProbeReplayVectors
