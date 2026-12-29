/-
# Oracle vectors for `CliPortGate.lean`

* `scopeCliFingerprint` over `none`, empty scope, single command path, multi-path
  scope, and disjoint scope.
* `cliUncovered` and `cliEvidenceGap` over absent, empty, covered, partial,
  uncovered, and stale CLI evidence.
* `cliPortGatePass` over zero-flag pass/fail, prose/permutation invariance,
  relaxation flags (`allowAdded`, `allowMissing`, `skipEvidence`, `acceptSkew`),
  priority ordering (`skew (5) > evidence (4) > drift (3)`), and scoped subset
  soundness (out-of-scope additions/removals/changes ignored vs in-scope drift).
-/
import NascaProofs.CliPortGate
import OracleExport.CliFingerprintVectors
import OracleExport.PortGateVectors
import OracleExport.Gen

namespace Nasca.Oracle.CliPortGateVectors

open Lean Nasca.CliContract Nasca.CliFingerprint Nasca.PortGate Nasca.CliPortGate Nasca.Oracle
open Nasca.Oracle.CliFingerprintVectors
open Nasca.Oracle.PortGateVectors
  (flagsJson gateDecisionJson allowAddedFlags allowMissingFlags bothAllowFlags
   skipEvidenceFlags acceptSkew12 acceptSkew13 acceptSkew21)

def cliPortEvidenceJson (ev : CliPortEvidence) : Json :=
  Json.mkObj [
    ("required", toJson ev.required),
    ("covered", toJson ev.covered),
    ("stale", toJson ev.stale)
  ]

def optCliPortEvidenceJson : Option CliPortEvidence → Json
  | none => Json.null
  | some ev => cliPortEvidenceJson ev

def optScopeJson : Option (List (List Nat)) → Json
  | none => Json.null
  | some paths => toJson paths

def scopeSamples : List (Option (List (List Nat))) := [
  none,
  some [],
  some [[1]],
  some [[1, 2]],
  some [[1], [1, 2]],
  some [[99]]
]

def evValid : CliPortEvidence := { required := [1, 2, 3], covered := [3, 2, 1, 9], stale := [] }
def evEmpty : CliPortEvidence := { required := [], covered := [], stale := [] }
def evUncovered : CliPortEvidence := { required := [1, 2, 3], covered := [1, 3], stale := [] }
def evStale : CliPortEvidence := { required := [1, 2], covered := [1, 2], stale := [2] }
def evBothBad : CliPortEvidence := { required := [1, 2], covered := [1], stale := [1] }

def evidenceSamples : List CliPortEvidence := [
  evEmpty,
  evValid,
  evUncovered,
  evStale,
  evBothBad,
  { required := [], covered := [5], stale := [5] }
]

def optEvidenceSamples : List (Option CliPortEvidence) :=
  none :: evidenceSamples.map some

def v2ChangedCliFp : CliFingerprint :=
  { cmdChangedFp with version := 2 }

def cliGateCases :
    List (Flags × Option (List (List Nat)) × CliFingerprint × CliFingerprint × Option CliPortEvidence) := [
  -- Strict zero-flag happy paths
  (zeroFlags, none, baseCliFp, baseCliFp, some evValid),
  (zeroFlags, none, baseCliFp, proseCliFp, some evValid),
  (zeroFlags, none, baseCliFp, permCliFp, some evValid),
  (zeroFlags, none, baseCliFp, baseCliFp, some evEmpty),
  -- Evidence failure paths (exit 4)
  (zeroFlags, none, baseCliFp, baseCliFp, none),
  (zeroFlags, none, baseCliFp, baseCliFp, some evUncovered),
  (zeroFlags, none, baseCliFp, baseCliFp, some evStale),
  (zeroFlags, none, baseCliFp, baseCliFp, some evBothBad),
  -- --skip-evidence
  (skipEvidenceFlags, none, baseCliFp, baseCliFp, none),
  (skipEvidenceFlags, none, baseCliFp, baseCliFp, some evUncovered),
  (skipEvidenceFlags, none, baseCliFp, baseCliFp, some evStale),
  -- Structural drift & relaxation flags (exit 3 vs 0)
  (zeroFlags, none, baseCliFp, cmdAddedFp, some evValid),
  (allowAddedFlags, none, baseCliFp, cmdAddedFp, some evValid),
  (allowMissingFlags, none, baseCliFp, cmdAddedFp, some evValid),
  (bothAllowFlags, none, baseCliFp, cmdAddedFp, some evValid),
  (zeroFlags, none, baseCliFp, cmdMissingFp, some evValid),
  (allowMissingFlags, none, baseCliFp, cmdMissingFp, some evValid),
  (allowAddedFlags, none, baseCliFp, cmdMissingFp, some evValid),
  (zeroFlags, none, baseCliFp, cmdChangedFp, some evValid),
  (bothAllowFlags, none, baseCliFp, cmdChangedFp, some evValid),
  (zeroFlags, none, baseCliFp, keyAddedFp, some evValid),
  (allowAddedFlags, none, baseCliFp, keyAddedFp, some evValid),
  (zeroFlags, none, baseCliFp, keyMissingFp, some evValid),
  (allowMissingFlags, none, baseCliFp, keyMissingFp, some evValid),
  (zeroFlags, none, baseCliFp, formatsChangedFp, some evValid),
  -- Version skew & failure priority: skew (5) > evidence (4) > drift (3)
  (zeroFlags, none, baseCliFp, v2CliFp, some evValid),
  (zeroFlags, none, baseCliFp, v2ChangedCliFp, none),
  (acceptSkew12, none, baseCliFp, v2CliFp, some evValid),
  (acceptSkew12, none, baseCliFp, v2ChangedCliFp, none),
  (acceptSkew12, none, baseCliFp, v2ChangedCliFp, some evValid),
  (acceptSkew13, none, baseCliFp, v2CliFp, some evValid),
  (acceptSkew21, none, baseCliFp, v2CliFp, some evValid),
  ({ acceptSkew12 with skipEvidence := true }, none, baseCliFp, v2CliFp, none),
  -- Scoped subset soundness
  (zeroFlags, some [[1]], baseCliFp, cmdAddedFp, some evValid),
  (zeroFlags, some [[1]], baseCliFp, cmdMissingFp, some evValid),
  (zeroFlags, some [[1]], baseCliFp, cmdChangedFp, some evValid),
  (zeroFlags, some [[1, 2]], baseCliFp, cmdChangedFp, some evValid),
  (zeroFlags, some [[1, 2]], baseCliFp, cmdMissingFp, some evValid),
  (zeroFlags, some [[2]], baseCliFp, cmdAddedFp, some evValid),
  (allowAddedFlags, some [[2]], baseCliFp, cmdAddedFp, some evValid)
]

def vectors : Vectors := {
  model := "CliPortGate"
  leanFile := "CliPortGate"
  notes := [
    encodingNote,
    "CliPortEvidence is {\"required\": [Nat], \"covered\": [Nat], \"stale\": [Nat]}; Option CliPortEvidence is null or CliPortEvidence.",
    "scope is null (unscoped) or [[Nat]] (list of in-scope command paths).",
    "scopeCliFingerprint input: {\"scope\": Option [[Nat]], \"fp\": CliFingerprint}; output: CliFingerprint.",
    "cliPortGatePass input: {\"flags\": Flags, \"scope\": Option [[Nat]], \"from\": CliFingerprint, \"to\": CliFingerprint, \"evidence\": Option CliPortEvidence}; output: GateDecision {\"failureClass\": null|PortFailureClass, \"exitCode\": Nat, \"passed\": Bool}."
  ]
  fns := [
    { lean := "scopeCliFingerprint", rust := "model_scope_cli_fingerprint",
      cases := scopeSamples.map fun scope =>
        case (Json.mkObj [
            ("scope", optScopeJson scope),
            ("fp", cliFingerprintJson baseCliFp)
          ]) (cliFingerprintJson (scopeCliFingerprint scope baseCliFp)) },
    { lean := "cliUncovered", rust := "model_cli_uncovered",
      cases := evidenceSamples.map fun ev =>
        case (cliPortEvidenceJson ev) (toJson (cliUncovered ev)) },
    { lean := "cliEvidenceGap", rust := "model_cli_evidence_gap",
      cases := optEvidenceSamples.map fun ev =>
        case (optCliPortEvidenceJson ev) (toJson (cliEvidenceGap ev)) },
    { lean := "cliPortGatePass", rust := "model_cli_port_gate_pass",
      cases := cliGateCases.map fun (flags, scope, fromDoc, toDoc, ev) =>
        case (Json.mkObj [
            ("flags", flagsJson flags),
            ("scope", optScopeJson scope),
            ("from", cliFingerprintJson fromDoc),
            ("to", cliFingerprintJson toDoc),
            ("evidence", optCliPortEvidenceJson ev)
          ]) (gateDecisionJson (cliPortGatePass flags scope fromDoc toDoc ev)) }
  ]
}

end Nasca.Oracle.CliPortGateVectors
