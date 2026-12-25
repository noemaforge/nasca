/-
# Oracle vectors for `PortGate.lean`

* `classifyDelta` on added/missing/changed under all allow-flag combinations.
* `evidenceMissingFails` on all evidence-missing x skip-evidence booleans.
* `skewAccepted` and `skewFails` on representative accept-skew pairs and
  observed version pairs (default, exact match, reversed/mismatched pairs).
* `deltasAllowed` on delta lists including rename pairs under all allow flags.
* `decideGate` on all eight failure-signal combinations (priority and exit
  codes).
* `gatePass` on equal, prose-only, added, missing, changed, rename, evidence
  missing/skip, skew default/accepted/mismatch, and combined cases.
* `uncovered`, `evidenceGap` and `portGatePass` on port sidecars that are
  absent, empty, partial, complete, stale and unchecked (issue #186).
-/
import NascaProofs.PortGate
import OracleExport.FingerprintVectors
import OracleExport.Gen

namespace Nasca.Oracle.PortGateVectors

open Lean Nasca.Fingerprint Nasca.PortGate Nasca.Oracle
open Nasca.Oracle.FingerprintVectors

def versionPairJson (pair : VersionPair) : Json :=
  Json.mkObj [
    ("fromVersion", toJson pair.fromVersion),
    ("toVersion", toJson pair.toVersion)
  ]

def flagsJson (flags : Flags) : Json :=
  Json.mkObj [
    ("allowAdded", toJson flags.allowAdded),
    ("allowMissing", toJson flags.allowMissing),
    ("skipEvidence", toJson flags.skipEvidence),
    ("acceptSkew", match flags.acceptSkew with
      | none => Json.null
      | some pair => versionPairJson pair)
  ]

def gradeName : PortGrade → String
  | .portDrift => "portDrift"
  | .portAdded => "portAdded"
  | .portMissing => "portMissing"
  | .evidenceMissing => "evidenceMissing"
  | .fingerprintSkew => "fingerprintSkew"
  | .outOfScope => "outOfScope"

def failureClassName : PortFailureClass → String
  | .structuralDrift => "structuralDrift"
  | .missingEvidence => "missingEvidence"
  | .fingerprintSkew => "fingerprintSkew"

def optionFailureJson : Option PortFailureClass → Json
  | none => Json.null
  | some failure => toJson (failureClassName failure)

def deltaDecisionJson (decision : DeltaDecision) : Json :=
  Json.mkObj [
    ("grade", toJson (gradeName decision.grade)),
    ("allowed", toJson decision.allowed)
  ]

def gateDecisionJson (decision : GateDecision) : Json :=
  Json.mkObj [
    ("failureClass", optionFailureJson decision.failureClass),
    ("exitCode", toJson decision.exitCode),
    ("passed", toJson decision.passed)
  ]

def allowFlagSamples : List Flags := [
  zeroFlags,
  { zeroFlags with allowAdded := true },
  { zeroFlags with allowMissing := true },
  { zeroFlags with allowAdded := true, allowMissing := true }
]

def allDeltaClasses : List DeltaClass := [.added, .missing, .changed]

def acceptSkewSamples : List (Option VersionPair) := [
  none,
  some { fromVersion := 1, toVersion := 2 },
  some { fromVersion := 2, toVersion := 1 },
  some { fromVersion := 1, toVersion := 3 }
]

def versionPairSamples : List (Nat × Nat) := [
  (1, 2), (2, 1), (1, 1), (1, 3), (2, 3)
]

def skewFlags : List Flags :=
  acceptSkewSamples.map fun pair => { zeroFlags with acceptSkew := pair }

def deltaListSamples : List (List Delta) := [
  [],
  renameDeltas 7 8,
  [ { deltaClass := .added, target := 3, likelyRename := none } ],
  [ { deltaClass := .missing, target := 4, likelyRename := none } ],
  [ { deltaClass := .changed, target := 5, likelyRename := none } ],
  [ { deltaClass := .added, target := 3, likelyRename := none },
    { deltaClass := .missing, target := 4, likelyRename := none },
    { deltaClass := .changed, target := 5, likelyRename := none } ]
]

def boolTriples : List (Bool × Bool × Bool) :=
  [false, true].flatMap fun a =>
    [false, true].flatMap fun b =>
      [false, true].map fun c => (a, b, c)

def withVersion (doc : Fingerprint) (version : Nat) : Fingerprint :=
  Nasca.PortGate.withVersion doc version

def baseFp : Fingerprint := fingerprint baseContract
def proseFp : Fingerprint := fingerprint proseEditedContract
def addedFp : Fingerprint :=
  { baseFp with schemas := baseFp.schemas ++ [
      { name := 2, shape := canonicalShape [(14, 8), (15, 2)], refs := [] }
    ] }
def missingFp : Fingerprint :=
  { baseFp with schemas := [] }
def changedFp : Fingerprint :=
  { baseFp with schemas := [
      { name := 1, shape := canonicalShape [(14, 9), (15, 2)], refs := [] }
    ] }
def renameFp : Fingerprint :=
  { baseFp with schemas := [
      { name := 2, shape := canonicalShape [(14, 1), (15, 2), (39, 7)], refs := [] }
    ] }

def bothAllowFlags : Flags :=
  { zeroFlags with allowAdded := true, allowMissing := true }

def allowAddedFlags : Flags :=
  { zeroFlags with allowAdded := true }

def allowMissingFlags : Flags :=
  { zeroFlags with allowMissing := true }

def skipEvidenceFlags : Flags :=
  { zeroFlags with skipEvidence := true }

def acceptSkew12 : Flags :=
  { zeroFlags with acceptSkew := some { fromVersion := 1, toVersion := 2 } }

def acceptSkew13 : Flags :=
  { zeroFlags with acceptSkew := some { fromVersion := 1, toVersion := 3 } }

def acceptSkew21 : Flags :=
  { zeroFlags with acceptSkew := some { fromVersion := 2, toVersion := 1 } }

def gatePassCases : List (Flags × Fingerprint × Fingerprint × Bool) := [
  (zeroFlags, baseFp, baseFp, false),
  (zeroFlags, baseFp, baseFp, true),
  (skipEvidenceFlags, baseFp, baseFp, true),
  (zeroFlags, baseFp, proseFp, false),
  (zeroFlags, baseFp, addedFp, false),
  (allowAddedFlags, baseFp, addedFp, false),
  (allowMissingFlags, baseFp, addedFp, false),
  (bothAllowFlags, baseFp, addedFp, false),
  (zeroFlags, baseFp, missingFp, false),
  (allowMissingFlags, baseFp, missingFp, false),
  (allowAddedFlags, baseFp, missingFp, false),
  (bothAllowFlags, baseFp, missingFp, false),
  (zeroFlags, baseFp, changedFp, false),
  (bothAllowFlags, baseFp, changedFp, false),
  (zeroFlags, baseFp, renameFp, false),
  (allowAddedFlags, baseFp, renameFp, false),
  (allowMissingFlags, baseFp, renameFp, false),
  (bothAllowFlags, baseFp, renameFp, false),
  (zeroFlags, withVersion baseFp 1, withVersion baseFp 2, false),
  (acceptSkew12, withVersion baseFp 1, withVersion baseFp 2, false),
  (acceptSkew13, withVersion baseFp 1, withVersion baseFp 2, false),
  (acceptSkew21, withVersion baseFp 1, withVersion baseFp 2, false),
  (acceptSkew12, withVersion baseFp 1, withVersion changedFp 2, false),
  (acceptSkew12, withVersion baseFp 1, withVersion baseFp 2, true),
  ({ acceptSkew12 with skipEvidence := true }, withVersion baseFp 1,
    withVersion baseFp 2, true)
]

def portEvidenceJson (evidence : PortEvidence) : Json :=
  Json.mkObj [
    ("present", toJson evidence.present),
    ("required", toJson evidence.required),
    ("covered", toJson evidence.covered),
    ("stale", match evidence.stale with
      | none => Json.null
      | some elements => toJson elements),
    ("malformed", toJson evidence.malformed)
  ]

def portEvidenceSamples : List PortEvidence :=
  [false, true].flatMap fun present =>
    [([], []), ([1, 2, 3], []), ([1, 2, 3], [2]), ([1, 2, 3], [3, 2, 1, 9]), ([], [4])].flatMap
      fun (required, covered) =>
        [none, some [], some [2]].flatMap fun stale =>
          [[], [7]].map fun malformed => ⟨present, required, covered, stale, malformed⟩

def vectors : Vectors := {
  model := "PortGate"
  leanFile := "PortGate"
  notes := [
    encodingNote,
    "Flags is {\"allowAdded\": Bool, \"allowMissing\": Bool, \"skipEvidence\": Bool, \"acceptSkew\": null or {\"fromVersion\": Nat, \"toVersion\": Nat}}.",
    "classifyDelta input: {\"flags\": Flags, \"deltaClass\": \"added\"|\"missing\"|\"changed\"}; output: {\"grade\": PortGrade, \"allowed\": Bool}.",
    "evidenceMissingFails input: {\"evidenceMissing\": Bool, \"skipEvidence\": Bool}; skewAccepted/skewFails input: {\"flags\": Flags, \"fromVersion\": Nat, \"toVersion\": Nat}.",
    "deltasAllowed input: {\"flags\": Flags, \"deltas\": [Delta]}; decideGate input: {\"skewFailed\": Bool, \"evidenceFailed\": Bool, \"driftFailed\": Bool}; output: {\"failureClass\": null or PortFailureClass, \"exitCode\": Nat, \"passed\": Bool}.",
    "gatePass input: {\"flags\": Flags, \"from\": Fingerprint, \"to\": Fingerprint, \"evidenceMissing\": Bool}; output: Bool. Cases cover every row of the port semantics table, including rename under both flags, evidence missing/skip, skew default/accepted/mismatch, and priority/exit combinations."
  ]
  fns := [
    { lean := "classifyDelta", rust := "classify_delta",
      cases := allowFlagSamples.flatMap fun flags =>
        allDeltaClasses.map fun deltaClass =>
          case (Json.mkObj [
              ("flags", flagsJson flags),
              ("deltaClass", toJson (deltaClassName deltaClass))
            ]) (deltaDecisionJson (classifyDelta flags deltaClass)) },
    { lean := "evidenceMissingFails", rust := "evidence_missing_fails",
      cases := [false, true].flatMap fun evidenceMissing =>
        [false, true].map fun skipEvidence =>
          case (Json.mkObj [
              ("evidenceMissing", toJson evidenceMissing),
              ("skipEvidence", toJson skipEvidence)
            ]) (toJson (evidenceMissingFails evidenceMissing skipEvidence)) },
    { lean := "skewAccepted", rust := "skew_accepted",
      cases := skewFlags.flatMap fun flags =>
        versionPairSamples.map fun (fromVersion, toVersion) =>
          case (Json.mkObj [
              ("flags", flagsJson flags),
              ("fromVersion", toJson fromVersion),
              ("toVersion", toJson toVersion)
            ]) (toJson (skewAccepted flags fromVersion toVersion)) },
    { lean := "skewFails", rust := "skew_fails",
      cases := skewFlags.flatMap fun flags =>
        versionPairSamples.map fun (fromVersion, toVersion) =>
          case (Json.mkObj [
              ("flags", flagsJson flags),
              ("fromVersion", toJson fromVersion),
              ("toVersion", toJson toVersion)
            ]) (toJson (skewFails flags fromVersion toVersion)) },
    { lean := "deltasAllowed", rust := "deltas_allowed",
      cases := allowFlagSamples.flatMap fun flags =>
        deltaListSamples.map fun deltas =>
          case (Json.mkObj [
              ("flags", flagsJson flags),
              ("deltas", arr (deltas.map deltaJson))
            ]) (toJson (deltasAllowed flags deltas)) },
    { lean := "decideGate", rust := "decide_gate",
      cases := boolTriples.map fun (skewFailed, evidenceFailed, driftFailed) =>
        case (Json.mkObj [
            ("skewFailed", toJson skewFailed),
            ("evidenceFailed", toJson evidenceFailed),
            ("driftFailed", toJson driftFailed)
          ]) (gateDecisionJson (decideGate skewFailed evidenceFailed driftFailed)) },
    { lean := "gatePass", rust := "gate_pass",
      cases := gatePassCases.map fun (flags, fromDoc, toDoc, evidenceMissing) =>
        case (Json.mkObj [
            ("flags", flagsJson flags),
            ("from", fingerprintJson fromDoc),
            ("to", fingerprintJson toDoc),
            ("evidenceMissing", toJson evidenceMissing)
          ]) (toJson (gatePass flags fromDoc toDoc evidenceMissing)) },
    { lean := "uncovered", rust := "uncovered",
      cases := portEvidenceSamples.map fun evidence =>
        case (portEvidenceJson evidence) (toJson (uncovered evidence)) },
    { lean := "evidenceGap", rust := "evidence_gap",
      cases := portEvidenceSamples.map fun evidence =>
        case (portEvidenceJson evidence) (toJson (evidenceGap evidence)) },
    { lean := "portGatePass", rust := "port_gate_pass",
      cases := [zeroFlags, skipEvidenceFlags].flatMap fun flags =>
        [(baseFp, baseFp), (baseFp, changedFp)].flatMap fun (fromDoc, toDoc) =>
          [false, true].flatMap fun originalPresent =>
            portEvidenceSamples.map fun evidence =>
              case (Json.mkObj [
                  ("flags", flagsJson flags),
                  ("from", fingerprintJson fromDoc),
                  ("to", fingerprintJson toDoc),
                  ("originalPresent", toJson originalPresent),
                  ("evidence", portEvidenceJson evidence)
                ]) (toJson (portGatePass flags fromDoc toDoc originalPresent evidence)) }
  ]
}

end Nasca.Oracle.PortGateVectors
