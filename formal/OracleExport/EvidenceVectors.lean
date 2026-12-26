/-
# Oracle vectors for `Evidence.lean`

* `ElementKind.isStructural` on every element kind.
* `isAdmissible` on every element kind x the representative evidence values
  (including `observed 0` and `description` + `inferred`).
* `mergeEvidence` and `Evidence.le` on every ordered pair of representative
  evidence values.
* `applyProbe` on both `confirmed` values x every representative evidence
  value (covering the `observed n -> observed (n + 1)` increment and the
  mismatch identity).
* `Mark.of` on every outcome of a verdict, named or not.
* `decideExample` on every small body, some nested ones, and both policies.
* `withExamples` on several bodies, over a sidecar that has examples already.
-/
import NascaProofs.Evidence
import OracleExport.Gen
import OracleExport.SecurityVectors

namespace Nasca.Oracle.EvidenceVectors

open Lean Nasca.Oracle

def evidencePairInput (a b : Evidence) : Json :=
  Json.mkObj [("a", evidenceJson a), ("b", evidenceJson b)]

section Examples

open Nasca.Evidence Nasca.Security
open Nasca.Oracle.SecurityVectors (categoryJson)

def markJson : Mark → Json
  | .clear => "clear"
  | .undocumented none => "undocumented"
  | .undocumented (some category) => arr ["undocumented", categoryJson category]
  | .sensitive category => arr ["sensitive", categoryJson category]

def groupKey (array : Bool) : String := if array then "array" else "object"

mutual
def bodyJson : Body → Json
  | .scalar text => Json.mkObj [("scalar", toJson text)]
  | .group array members => Json.mkObj [(groupKey array, arr (membersJson members))]

def membersJson : Members → List Json
  | .nil => []
  | .cons name mark value rest =>
    arr [toJson name, markJson mark, bodyJson value] :: membersJson rest
end

mutual
def shownJson : Shown → Json
  | .scalar text => Json.mkObj [("scalar", toJson text)]
  | .redacted category => Json.mkObj [("redacted", categoryJson category)]
  | .group array members => Json.mkObj [(groupKey array, arr (shownMembersJson members))]

def shownMembersJson : ShownMembers → List Json
  | .nil => []
  | .cons name value rest => arr [toJson name, shownJson value] :: shownMembersJson rest
end

def outcomeJson : Outcome → Json
  | .merged value => arr ["merged", shownJson value]
  | .skipped .unfit => arr ["skipped", "unfit"]
  | .skipped .undocumented => arr ["skipped", "undocumented"]
  | .skipped .sensitive => arr ["skipped", "sensitive"]

def originJson (o : Origin) : Json :=
  Json.mkObj [("run", toJson o.run), ("step", toJson o.step),
    ("captured_at", toJson o.capturedAt), ("pointer", toJson o.pointer)]

def decisionJson (d : Nasca.Evidence.Decision) : Json :=
  Json.mkObj [("origin", originJson d.origin), ("outcome", outcomeJson d.outcome),
    ("hidden", arr (d.hidden.map fun (path, mark) => arr [toJson path, markJson mark]))]

def marks : List Mark := [.clear, .undocumented none, .sensitive .pii]

/-- A group of these members, named by their place. -/
def group (array : Bool) (members : List (Mark × Body)) : Body :=
  .group array (build 0 members)
where
  build (index : Nat) : List (Mark × Body) → Members
    | [] => .nil
    | (mark, value) :: rest =>
      .cons (if array then toString index else s!"f{index}") mark value (build (index + 1) rest)

/-- Every group of at most two of these values. -/
def groupsOf (values : List Body) : List Body :=
  let marked := marks.flatMap fun mark => values.map fun value => (mark, value)
  let lists := [[]] ++ marked.map (fun a => [a]) ++
    marked.flatMap fun a => marked.map fun b => [a, b]
  [false, true].flatMap fun array => lists.map (group array)

def nested : List Body :=
  let secret := group false [(.clear, .scalar "1"), (.sensitive .secret, .scalar "2")]
  let extra := group true [(.undocumented none, .scalar "3"), (.clear, .scalar "4")]
  [group false [(.clear, secret), (.clear, extra), (.sensitive .health, extra)],
    group true [(.clear, secret), (.clear, secret), (.undocumented none, secret)],
    group false [(.undocumented (some .pii), .scalar "6"), (.clear, .scalar "7")],
    -- Sensitive only inside something undocumented.
    group false [(.clear, .scalar "8"),
      (.undocumented none, group false [(.clear, group true [(.sensitive .pii, .scalar "9")])])],
    group false [(.clear, group true [(.clear, group false [(.sensitive .financial, secret)])]),
      (.clear, .scalar "5")]]

def bodies : List Body :=
  [.scalar "1", .scalar "\"x\""] ++ groupsOf [.scalar "1", group true []] ++ nested

/-- Every nested body, each from a step of its own, and one that does not fit. -/
def several : List Captured :=
  (nested.zipIdx.map fun (body, index) =>
    ⟨⟨index, s!"step {index}", s!"t{index}", s!"/p{index}"⟩, true, .clear, body⟩) ++
  [⟨⟨9, "unfit", "t9", "/p9"⟩, false, .clear, .scalar "1"⟩]

def capturedJson (c : Captured) : Json :=
  Json.mkObj [("origin", originJson c.origin), ("fits", toJson c.fits),
    ("mark", markJson c.mark), ("body", bodyJson c.body)]

def outcomes : List (Option (Option (Category × Confidence))) :=
  none :: some none :: ([.secret, .financial, .health, .pii].flatMap fun category =>
    [.low, .medium, .high].map fun confidence => some (some (category, confidence)))

end Examples

def vectors : Vectors := {
  model := "Evidence"
  leanFile := "Evidence"
  notes := [
    encodingNote,
    "Representative Evidence values: inferred, cited, static, observed 0, observed 1, observed 2, observed 7. observed 0 is included to exercise inadmissibility.",
    "isAdmissible input: {\"kind\": ElementKind, \"evidence\": Evidence}.",
    "mergeEvidence and Evidence.le input: {\"a\": Evidence, \"b\": Evidence}; Evidence.le output is a Bool, decide (mergeEvidence a b = b), which is the definition of Evidence.le.",
    "applyProbe input: {\"confirmed\": Bool, \"evidence\": Evidence}.",
    "A mark is \"clear\", \"undocumented\", [\"undocumented\", category] or [\"sensitive\", category]. A body is {\"scalar\": JSON text}, {\"object\": members} or {\"array\": members}, where a member is [name, mark, body]. A shown value has members [name, value] and can also be {\"redacted\": category}.",
    "Mark.of input: the outcome of a verdict, [category, confidence] or null, in {\"outcome\": ...}, or null when there is no element, and whether the contract names the value.",
    "withExamples output: the examples only."
  ]
  fns := [
    { lean := "ElementKind.isStructural", rust := "ElementKind::is_structural",
      cases := allElementKinds.map fun k =>
        case (toJson (elementKindName k)) (toJson k.isStructural) },
    { lean := "isAdmissible", rust := "is_admissible",
      cases := allElementKinds.flatMap fun k => evidenceSamples.map fun e =>
        case (Json.mkObj [("kind", toJson (elementKindName k)), ("evidence", evidenceJson e)])
          (toJson (isAdmissible k e)) },
    { lean := "mergeEvidence", rust := "merge_evidence",
      cases := evidenceSamples.flatMap fun a => evidenceSamples.map fun b =>
        case (evidencePairInput a b) (evidenceJson (mergeEvidence a b)) },
    { lean := "Evidence.le", rust := "Evidence::le",
      cases := evidenceSamples.flatMap fun a => evidenceSamples.map fun b =>
        case (evidencePairInput a b) (toJson (decide (mergeEvidence a b = b))) },
    { lean := "applyProbe", rust := "apply_probe",
      cases := [false, true].flatMap fun confirmed => evidenceSamples.map fun e =>
        case (Json.mkObj [("confirmed", toJson confirmed), ("evidence", evidenceJson e)])
          (evidenceJson (applyProbe confirmed e)) },
    { lean := "Nasca.Evidence.Mark.of", rust := "Mark::of",
      cases := [true, false].flatMap fun named => outcomes.map fun outcome =>
        case (Json.mkObj [("named", toJson named), ("verdict",
            SecurityVectors.optJson (fun o => Json.mkObj [("outcome",
              SecurityVectors.optJson (fun (category, confidence) =>
                arr [SecurityVectors.categoryJson category,
                  SecurityVectors.confidenceJson confidence]) o)]) outcome)])
          (markJson (Nasca.Evidence.Mark.of named (outcome.map fun o => ⟨o, none, none⟩))) },
    { lean := "Nasca.Evidence.decideExample", rust := "decide_example",
      cases := bodies.flatMap fun body => marks.flatMap fun mark =>
        [Nasca.Evidence.Policy.redact, .skip].flatMap fun policy =>
          (if mark = .clear then [true, false] else [true]).map fun fits =>
            let captured : Nasca.Evidence.Captured :=
              ⟨⟨3, "get user", "2026-01-02T03:04:05Z", "/paths/GET ~1u/responses/200"⟩, fits, mark, body⟩
            case (Json.mkObj [
                ("policy", if policy = .redact then "redact" else "skip"),
                ("origin", originJson captured.origin), ("fits", toJson fits),
                ("mark", markJson mark), ("body", bodyJson body)])
              (decisionJson (Nasca.Evidence.decideExample policy captured)) },
    { lean := "Nasca.Evidence.withExamples", rust := "with_examples",
      cases := [Nasca.Evidence.Policy.redact, .skip].flatMap fun policy =>
        [[], several, several.reverse].map fun captured =>
          let old : Nasca.Evidence.Sidecar := ⟨[], [⟨⟨1, "old", "t", "/p"⟩, .scalar "0"⟩]⟩
          case (Json.mkObj [("policy", if policy = .redact then "redact" else "skip"),
              ("captured", arr (captured.map capturedJson))])
            (arr ((Nasca.Evidence.withExamples old policy captured).examples.map fun e =>
              Json.mkObj [("origin", originJson e.origin), ("value", shownJson e.value)])) }
  ]
}

end Nasca.Oracle.EvidenceVectors
