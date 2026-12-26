/-
# Oracle vectors for `Probe.lean`

* `verdictOf` on all 2 x 8 x 2 x 8 = 256 Observation combinations
  (`statusOk` x `expected` including `none` x `required` x `observed`
  including `missing`).
* `emitsTask` on every verdict.
* `confirm` on the representative Evidence values.
* `applyVerdict` on every verdict x 7 Evidence values x 3 citation tokens.
* `reconcile` on all 256 observations against a fixed state, plus one
  observation per verdict x every (7 evidence x 3 citation) state.
* `reconcileNegative` for every place with every status from 100 to 599, and
  with four lists of expected statuses and the statuses that matter, plus every
  state.
* `fuzz` for fields of every place and type with each rule on its own and
  combined, under five seeds, and `fuzzPattern` for sets of accepted texts.
-/
import NascaProofs.Probe
import OracleExport.Gen

namespace Nasca.Oracle.ProbeVectors

open Lean Nasca.Probe Nasca.Oracle

def primTypeName : PrimType → String
  | .null => "null"
  | .bool => "bool"
  | .int => "int"
  | .number => "number"
  | .string => "string"
  | .array => "array"
  | .object => "object"

def allPrimTypes : List PrimType := [
  .null, .bool, .int, .number, .string, .array, .object
]

def presenceJson : ObservedPresence → Json
  | .missing => toJson "missing"
  | .present ty => arr [toJson "present", toJson (primTypeName ty)]

def expectedJson : Option PrimType → Json
  | none => Json.null
  | some ty => toJson (primTypeName ty)

def observationJson (o : Observation) : Json :=
  Json.mkObj [
    ("statusOk", toJson o.statusOk),
    ("expected", expectedJson o.expected),
    ("required", toJson o.required),
    ("observed", presenceJson o.observed)
  ]

def stateJson (s : ProbeState) : Json :=
  Json.mkObj [
    ("evidence", evidenceJson s.evidence),
    ("citation", optNatJson s.citation)
  ]

def verdictName : ProbeVerdict → String
  | .confirmed => "confirmed"
  | .typeMismatch => "typeMismatch"
  | .missingRequired => "missingRequired"
  | .undocumentedField => "undocumentedField"
  | .unexpectedStatus => "unexpectedStatus"

def allVerdicts : List ProbeVerdict := [
  .confirmed, .typeMismatch, .missingRequired, .undocumentedField, .unexpectedStatus
]

def outcomeJson (o : ProbeOutcome) : Json :=
  Json.mkObj [
    ("verdict", toJson (verdictName o.verdict)),
    ("requeue", toJson o.requeue),
    ("evidence", evidenceJson o.evidence),
    ("citation", optNatJson o.citation)
  ]

def expectedOptions : List (Option PrimType) :=
  none :: allPrimTypes.map some

def allPresences : List ObservedPresence :=
  .missing :: allPrimTypes.map .present

def allObservations : List Observation :=
  [false, true].flatMap fun statusOk =>
    expectedOptions.flatMap fun expected =>
      [false, true].flatMap fun required =>
        allPresences.map fun observed =>
          { statusOk := statusOk, expected := expected, required := required, observed := observed }

def citationSamples : List (Option Nat) := [none, some 0, some 42]

def allStates : List ProbeState :=
  evidenceSamples.flatMap fun evidence =>
    citationSamples.map fun citation => { evidence := evidence, citation := citation }

def fixedState : ProbeState := { evidence := .cited, citation := some 7 }

def observationForVerdict : ProbeVerdict → Observation
  | .confirmed =>
    { statusOk := true, expected := none, required := false, observed := .missing }
  | .typeMismatch =>
    { statusOk := true, expected := some .int, required := true, observed := .present .string }
  | .missingRequired =>
    { statusOk := true, expected := some .string, required := true, observed := .missing }
  | .undocumentedField =>
    { statusOk := true, expected := none, required := false, observed := .present .string }
  | .unexpectedStatus =>
    { statusOk := false, expected := some .string, required := true, observed := .present .string }

def reconcileCases : List (Observation × ProbeState) :=
  (allObservations.map fun o => (o, fixedState))
  ++ (allVerdicts.flatMap fun v =>
    allStates.map fun s => (observationForVerdict v, s))

def placeName : Place → String
  | .path => "path"
  | .query => "query"
  | .header => "header"
  | .body => "body"

def allPlaces : List Place := [.path, .query, .header, .body]

def negativeVerdictName : NegativeVerdict → String
  | .rejected => "rejected"
  | .accepted => "accepted"
  | .serverError => "serverError"
  | .unexpected => "unexpected"
  | .blocked => "blocked"

def ruleName : Rule → String
  | .required => "required"
  | .type => "type"
  | .enum => "enum"
  | .minimum => "minimum"
  | .maximum => "maximum"
  | .minLength => "minLength"
  | .maxLength => "maxLength"
  | .minItems => "minItems"
  | .pattern => "pattern"

def textJson (t : List Char) : Json := toJson (String.ofList t)

def sentJson : Sent → Json
  | .omitted => toJson "omitted"
  | .text t => arr [toJson "text", textJson t]
  | .int i => arr [toJson "int", toJson i]
  | .bool b => arr [toJson "bool", toJson b]
  | .emptyArray => toJson "emptyArray"
  | .emptyObject => toJson "emptyObject"

def mutationJson (m : Mutation) : Json :=
  arr [toJson (ruleName m.rule), sentJson m.sent]

def optIntJson : Option Int → Json
  | none => Json.null
  | some i => toJson i

def fieldJson (f : Field) : Json :=
  Json.mkObj [
    ("place", toJson (placeName f.place)),
    ("ty", toJson (primTypeName f.ty)),
    ("required", toJson f.required),
    ("enumTexts", arr (f.enumTexts.map textJson)),
    ("enumInts", arr (f.enumInts.map toJson)),
    ("minimum", optIntJson f.minimum),
    ("exclusiveMinimum", optIntJson f.exclusiveMinimum),
    ("maximum", optIntJson f.maximum),
    ("exclusiveMaximum", optIntJson f.exclusiveMaximum),
    ("minLength", optNatJson f.minLength),
    ("maxLength", optNatJson f.maxLength),
    ("minItems", optNatJson f.minItems)
  ]

def negativeOutcomeJson (o : NegativeOutcome) : Json :=
  Json.mkObj [
    ("verdict", toJson (negativeVerdictName o.verdict)),
    ("requeue", toJson o.requeue),
    ("evidence", evidenceJson o.evidence),
    ("citation", optNatJson o.citation)
  ]

def expectedLists : List (List Nat) :=
  [[400], [401], [404, 422], [200, 302, 500]]

def statuses : List Nat :=
  [100, 199, 200, 204, 299, 300, 302, 399, 400, 401, 403, 404, 405, 406, 407,
   408, 409, 413, 415, 422, 425, 428, 429, 431, 499, 500, 503, 599]

def negativeCases : List (Place × List Nat × Nat × ProbeState) :=
  (allPlaces.flatMap fun place =>
    (List.range 500).map fun n => (place, [], n + 100, fixedState))
  ++ (allPlaces.flatMap fun place => expectedLists.flatMap fun expected =>
    statuses.map fun status => (place, expected, status, fixedState))
  ++ ([422, 200, 500, 302, 401].flatMap fun status =>
    allStates.map fun s => (.body, [], status, s))

def plainField (place : Place) (ty : PrimType) : Field := {
  place, ty, required := false, enumTexts := [], enumInts := [],
  minimum := none, exclusiveMinimum := none, maximum := none,
  exclusiveMaximum := none, minLength := none, maxLength := none,
  minItems := none }

/-- One change for each rule, and some that meet. -/
def fieldChanges : List (Field → Field) := [
  id,
  fun f => { f with required := true },
  fun f => { f with enumTexts := ["asc".toList, "descending".toList] },
  fun f => { f with enumTexts := [[]] },
  fun f => { f with enumTexts := ["é🙂".toList] },
  fun f => { f with enumInts := [3, -5, 9] },
  fun f => { f with enumTexts := ["1".toList], enumInts := [1] },
  fun f => { f with minimum := some 1 },
  fun f => { f with exclusiveMinimum := some 0 },
  fun f => { f with minimum := some (-3), exclusiveMinimum := some 5 },
  fun f => { f with maximum := some 100 },
  fun f => { f with exclusiveMaximum := some (-1) },
  fun f => { f with maximum := some 9223372036854775807, exclusiveMaximum := some 2 },
  fun f => { f with minimum := some (-9223372036854775808) },
  fun f => { f with minimum := some (-9007199254740987), maximum := some 9007199254740987 },
  fun f => { f with enumInts := [1, 9007199254740988] },
  fun f => { f with minLength := some 0 },
  fun f => { f with minLength := some 1 },
  fun f => { f with minLength := some 2 },
  fun f => { f with minLength := some 9, maxLength := some 12 },
  fun f => { f with maxLength := some 0 },
  fun f => { f with minLength := some 1024, maxLength := some 1024 },
  fun f => { f with minLength := some 1025, maxLength := some 1025 },
  fun f => { f with minItems := some 0 },
  fun f => { f with minItems := some 2 },
  fun f => { f with required := true, minimum := some 1, maximum := some 5,
                    minLength := some 3, maxLength := some 4, minItems := some 1 }
]

def fuzzSeeds : List (Nat × Nat) :=
  [(0, 0), (1, 0), (1, 1), (149, 7), (18446744073709551615, 1000)]

def fuzzCases : List (Nat × Nat × Field) :=
  fuzzSeeds.flatMap fun (seed, index) => allPlaces.flatMap fun place =>
    allPrimTypes.flatMap fun ty =>
      fieldChanges.map fun change => (seed, index, change (plainField place ty))

/-- Which of the candidates a pattern accepts, by their first character. -/
def acceptedStarts : List (List Char) :=
  [[], ['x'], ['7'], ['~'], ['x', '7'], ['7', '~'], ['x', '~'], ['x', '7', '~']]

def patternCases : List (Nat × Nat × List Char) :=
  fuzzSeeds.flatMap fun (seed, index) =>
    acceptedStarts.map fun starts => (seed, index, starts)

def startsIn (starts text : List Char) : Bool :=
  text.head?.any starts.contains

/-- Every list of up to four truth values. -/
def boolLists : List (List Bool) :=
  let longer := fun (lists : List (List Bool)) =>
    lists.flatMap fun list => [false :: list, true :: list]
  let one := longer [[]]
  let two := longer one
  let three := longer two
  [[]] ++ one ++ two ++ three ++ longer three

def routeCases : List (Option (List Bool) × List Bool) :=
  boolLists.map (fun calls => (none, calls)) ++
    boolLists.flatMap fun (named : List Bool) =>
      (boolLists.filter fun calls => calls.length == named.length).map fun calls =>
        (some named, calls)

def vectors : Vectors := {
  model := "Probe"
  leanFile := "Probe"
  notes := [
    encodingNote,
    "Observation is {\"statusOk\": Bool, \"expected\": PrimType or null, \"required\": Bool, \"observed\": \"missing\" or [\"present\", PrimType]}.",
    "ProbeState is {\"evidence\": Evidence, \"citation\": Nat or null}; ProbeOutcome is {\"verdict\": ProbeVerdict, \"requeue\": Bool, \"evidence\": Evidence, \"citation\": Nat or null}.",
    "applyVerdict input: {\"verdict\": ProbeVerdict, \"state\": ProbeState}; output: ProbeState.",
    "reconcile input: {\"observation\": Observation, \"state\": ProbeState}; output: ProbeOutcome.",
    "verdictOf covers all 256 Observation combinations; reconcile covers all 256 observations against a fixed state plus one observation per verdict x all 7 Evidence values x citation tokens none, 0, 42.",
    "Representative Evidence values: inferred, cited, static, observed 0, observed 1, observed 2, observed 7.",
    "reconcileNegative input: {\"place\": Place, \"expected\": [Nat], \"status\": Nat, \"state\": ProbeState}; output: {\"verdict\": NegativeVerdict, \"requeue\": Bool, \"evidence\": Evidence, \"citation\": Nat or null}.",
    "Sent is \"omitted\", \"emptyArray\", \"emptyObject\", [\"text\", String], [\"int\", Int] or [\"bool\", Bool]; Mutation is [Rule, Sent].",
    "fuzz input: {\"seed\": Nat, \"index\": Nat, \"field\": Field}; output: [Mutation]. Seeds are below 2^64.",
    "fuzzPattern input: {\"seed\": Nat, \"index\": Nat, \"acceptedStarts\": String}; the pattern accepts a text exactly when its first character is in acceptedStarts. Output: Mutation or null."
  ]
  fns := [
    { lean := "verdictOf", rust := "verdict_of",
      cases := allObservations.map fun o =>
        case (observationJson o) (toJson (verdictName (verdictOf o))) },
    { lean := "emitsTask", rust := "emits_task",
      cases := allVerdicts.map fun v =>
        case (toJson (verdictName v)) (toJson (emitsTask v)) },
    { lean := "confirm", rust := "confirm",
      cases := evidenceSamples.map fun e =>
        case (evidenceJson e) (evidenceJson (confirm e)) },
    { lean := "applyVerdict", rust := "apply_verdict",
      cases := allVerdicts.flatMap fun v => allStates.map fun s =>
        case (Json.mkObj [
          ("verdict", toJson (verdictName v)),
          ("state", stateJson s)
        ]) (stateJson (applyVerdict v s)) },
    { lean := "reconcile", rust := "reconcile",
      cases := reconcileCases.map fun (o, s) =>
        case (Json.mkObj [
          ("observation", observationJson o),
          ("state", stateJson s)
        ]) (outcomeJson (reconcile o s)) },
    { lean := "selectRoute", rust := "select_route",
      cases := routeCases.map fun (named, calls) =>
        case (Json.mkObj [("named", (named.map toJson).getD Json.null), ("calls", toJson calls)])
          (((selectRoute named calls).map toJson).getD Json.null) },
    { lean := "reconcileNegative", rust := "reconcile_negative",
      cases := negativeCases.map fun (place, expected, status, s) =>
        case (Json.mkObj [
          ("place", toJson (placeName place)),
          ("expected", toJson expected),
          ("status", toJson status),
          ("state", stateJson s)
        ]) (negativeOutcomeJson (reconcileNegative place expected status s)) },
    { lean := "fuzz", rust := "fuzz",
      cases := fuzzCases.map fun (seed, index, f) =>
        case (Json.mkObj [
          ("seed", toJson seed), ("index", toJson index), ("field", fieldJson f)
        ]) (arr ((fuzz seed index f).map mutationJson)) },
    { lean := "fuzzPattern", rust := "fuzz_pattern",
      cases := patternCases.map fun (seed, index, starts) =>
        case (Json.mkObj [
          ("seed", toJson seed), ("index", toJson index),
          ("acceptedStarts", textJson starts)
        ]) (match fuzzPattern seed index (startsIn starts) with
          | some m => mutationJson m
          | none => Json.null) }
  ]
}

end Nasca.Oracle.ProbeVectors
