/-
# Port-gate decision model

Models the pure decisions behind `src/core/port_gate.rs` and the `nasca changes
--profile port` gate (issue #139): delta classification and relaxation flags,
missing-evidence and version-skew rules, failure priority and exit-code
mapping, and the pass/fail decision over abstract fingerprints.

## Abstractions

* Fingerprint documents, delta classes and delta lists come from
  `Nasca.Fingerprint`; their field/value/name identities are opaque `Nat`s.
* Version pairs are natural-number pairs; evidence presence, skip-evidence,
  allow-added/allow-missing and accepted-skew flags are finite booleans/options.
* `gatePass` combines the three independent failure signals with priority
  skew > missing evidence > structural drift. Its evidence signal is one
  boolean; which side is missing and the warning text stay in Rust.
* `portGatePass` (issue #186) supplies that signal from what the port's
  sidecar says: the contract elements that need evidence (`required`), the
  ones it supports (`covered`), and, when the port's source was given, the
  citations that no longer verify (`stale`). Contract elements are opaque
  `Nat`s; reading the sidecar and checking citations stay in Rust.

## Boundary

Not modelled here: reading git/plain files, assembling contracts, parsing
`--accept-fingerprint-skew X:Y` strings, manifest scope validation, report and
SARIF rendering, and warning wording. Those are Rust's responsibility; this
file proves the decision core once those facts and flags are supplied.
-/
import NascaProofs.Fingerprint

namespace Nasca.PortGate

open Nasca.Fingerprint

/-- Exact directional fingerprint version pair accepted by skew relaxation. -/
structure VersionPair where
  fromVersion : Nat
  toVersion : Nat
  deriving DecidableEq, Repr

/-- Relaxation flags for the port gate. -/
structure Flags where
  allowAdded : Bool := false
  allowMissing : Bool := false
  skipEvidence : Bool := false
  acceptSkew : Option VersionPair := none
  deriving DecidableEq, Repr

/-- No relaxation flags: the strict default. -/
def zeroFlags : Flags := {}

/-- Per-delta grade in the port profile. -/
inductive PortGrade
  | portDrift
  | portAdded
  | portMissing
  | evidenceMissing
  | fingerprintSkew
  | outOfScope
  deriving DecidableEq, Repr

/-- Failure class of the port profile gate, used for distinct exit codes. -/
inductive PortFailureClass
  | structuralDrift
  | missingEvidence
  | fingerprintSkew
  deriving DecidableEq, Repr

/-- Classification decision for one fingerprint delta. -/
structure DeltaDecision where
  grade : PortGrade
  allowed : Bool
  deriving DecidableEq, Repr

/-- Classify one fingerprint delta class under the active relaxation flags. -/
def classifyDelta (flags : Flags) (deltaClass : DeltaClass) : DeltaDecision :=
  match deltaClass with
  | .added => { grade := .portAdded, allowed := flags.allowAdded }
  | .missing => { grade := .portMissing, allowed := flags.allowMissing }
  | .changed => { grade := .portDrift, allowed := false }

/-- Whether missing evidence fails: yes unless `--skip-evidence` is active. -/
def evidenceMissingFails (evidenceMissing skipEvidence : Bool) : Bool :=
  evidenceMissing && !skipEvidence

/-- Whether the exact observed version pair is accepted. -/
def skewAccepted (flags : Flags) (fromVersion toVersion : Nat) : Bool :=
  match flags.acceptSkew with
  | none => false
  | some pair =>
    decide (pair.fromVersion = fromVersion ∧ pair.toVersion = toVersion)

/-- Whether version skew fails: versions differ and the exact pair is not accepted. -/
def skewFails (flags : Flags) (fromVersion toVersion : Nat) : Bool :=
  decide (fromVersion ≠ toVersion) && !(skewAccepted flags fromVersion toVersion)

/-- Whether one delta is allowed under the active flags. -/
def deltaAllowed (flags : Flags) (delta : Delta) : Bool :=
  (classifyDelta flags delta.deltaClass).allowed

/-- Whether every delta is allowed under the active flags. -/
def deltasAllowed (flags : Flags) (deltas : List Delta) : Bool :=
  deltas.all (fun delta => deltaAllowed flags delta)

/-- Whether structural drift fails after applying delta relaxation flags. -/
def driftFails (flags : Flags) (fromDoc toDoc : Fingerprint) : Bool :=
  !(deltasAllowed flags (diffFingerprints fromDoc toDoc))

/-- Failure priority: skew > missing evidence > structural drift. -/
def decideFailure (skewFailed evidenceFailed driftFailed : Bool) : Option PortFailureClass :=
  if skewFailed then some .fingerprintSkew
  else if evidenceFailed then some .missingEvidence
  else if driftFailed then some .structuralDrift
  else none

/-- Map a failure class to its distinct process exit code. -/
def exitCodeFor : Option PortFailureClass → Nat
  | some .structuralDrift => 3
  | some .missingEvidence => 4
  | some .fingerprintSkew => 5
  | none => 0

/-- Complete port-gate decision: failure class, exit code, and pass flag. -/
structure GateDecision where
  failureClass : Option PortFailureClass
  exitCode : Nat
  passed : Bool
  deriving DecidableEq, Repr

/-- Combine the three failure signals with priority skew > evidence > drift. -/
def decideGate (skewFailed evidenceFailed driftFailed : Bool) : GateDecision :=
  let failureClass := decideFailure skewFailed evidenceFailed driftFailed
  let exitCode := exitCodeFor failureClass
  { failureClass := failureClass, exitCode := exitCode, passed := exitCode == 0 }

/-- The abstract port gate over modelled fingerprints. -/
def gatePass (flags : Flags) (fromDoc toDoc : Fingerprint)
    (evidenceMissing : Bool) : Bool :=
  let skewFailed := skewFails flags fromDoc.version toDoc.version
  let evidenceFailed := evidenceMissingFails evidenceMissing flags.skipEvidence
  let driftFailed := driftFails flags fromDoc toDoc
  (decideGate skewFailed evidenceFailed driftFailed).passed

/-- What the port's `evidence.json` says about its own contract. -/
structure PortEvidence where
  /-- The sidecar exists. -/
  present : Bool
  /-- Contract elements in scope that need evidence. -/
  required : List Nat
  /-- Elements with an admissible, cited entry. -/
  covered : List Nat
  /-- Elements whose citation failed against the port's source, or `none`
  when no source was given and citations were not checked. -/
  stale : Option (List Nat)
  /-- Structural problems of the sidecar that are not about a required
  element: a missing or wrong document field, or another malformed entry in
  scope. A malformed entry for a required element does not cover it. -/
  malformed : List Nat
  deriving DecidableEq, Repr

/-- Contract elements the sidecar does not support. -/
def uncovered (evidence : PortEvidence) : List Nat :=
  evidence.required.filter (fun element => !evidence.covered.contains element)

/-- Citations known to be stale; none when they were not checked. -/
def staleElements (evidence : PortEvidence) : List Nat :=
  evidence.stale.getD []

/-- Whether the port's evidence fails to support its contract. -/
def evidenceGap (evidence : PortEvidence) : Bool :=
  !evidence.present || !(uncovered evidence).isEmpty ||
    !(staleElements evidence).isEmpty || !evidence.malformed.isEmpty

/-- The port gate over the original's evidence presence and the port's
evidence content. -/
def portGatePass (flags : Flags) (fromDoc toDoc : Fingerprint)
    (originalPresent : Bool) (evidence : PortEvidence) : Bool :=
  gatePass flags fromDoc toDoc (!originalPresent || evidenceGap evidence)

/-- Rename delta pair: a missing old schema plus an added new schema. -/
def renameDeltas (oldName newName : Nat) : List Delta :=
  [ { deltaClass := .missing,
      target := oldName,
      likelyRename := some { fromName := oldName, toName := newName } },
    { deltaClass := .added,
      target := newName,
      likelyRename := some { fromName := oldName, toName := newName } } ]

/-- Copy a fingerprint with a different format version. -/
def withVersion (doc : Fingerprint) (version : Nat) : Fingerprint :=
  { doc with version := version }

/-- Count deltas of one class. -/
def countClass (deltaClass : DeltaClass) : List Delta → Nat
  | [] => 0
  | delta :: rest =>
    (if delta.deltaClass = deltaClass then 1 else 0) + countClass deltaClass rest

/-! ## Supporting lemmas -/

theorem deltasAllowed_zeroFlags (deltas : List Delta) :
    deltasAllowed zeroFlags deltas = deltas.isEmpty := by
  cases deltas with
  | nil => rfl
  | cons delta rest =>
    rcases delta with ⟨deltaClass, target, likelyRename⟩
    cases deltaClass <;>
      simp [deltasAllowed, deltaAllowed, classifyDelta, zeroFlags]

theorem skewAccepted_eq_true_iff (flags : Flags) (fromVersion toVersion : Nat) :
    skewAccepted flags fromVersion toVersion = true ↔
      flags.acceptSkew = some { fromVersion := fromVersion, toVersion := toVersion } := by
  unfold skewAccepted
  cases flags.acceptSkew with
  | none => simp
  | some pair =>
    rcases pair with ⟨pairFrom, pairTo⟩
    simp [VersionPair.mk.injEq]

theorem delta_count_conservation (deltas : List Delta) :
    deltas.length =
      countClass .added deltas + countClass .missing deltas + countClass .changed deltas := by
  induction deltas with
  | nil => rfl
  | cons delta rest ih =>
    rcases delta with ⟨deltaClass, target, likelyRename⟩
    cases deltaClass <;> simp [countClass] at ih ⊢ <;> omega

private theorem decideGate_passed_iff (skewFailed evidenceFailed driftFailed : Bool) :
    (decideGate skewFailed evidenceFailed driftFailed).passed = true ↔
      skewFailed = false ∧ evidenceFailed = false ∧ driftFailed = false := by
  unfold decideGate decideFailure exitCodeFor
  cases skewFailed <;> cases evidenceFailed <;> cases driftFailed <;> simp

private theorem gatePass_eq_true_iff (flags : Flags) (fromDoc toDoc : Fingerprint)
    (evidenceMissing : Bool) :
    gatePass flags fromDoc toDoc evidenceMissing = true ↔
      skewFails flags fromDoc.version toDoc.version = false ∧
      evidenceMissingFails evidenceMissing flags.skipEvidence = false ∧
      driftFails flags fromDoc toDoc = false := by
  unfold gatePass
  exact decideGate_passed_iff _ _ _

private theorem fingerprint_eq_iff (left right : Fingerprint) :
    left = right ↔
      left.version = right.version ∧ left.operations = right.operations ∧
        left.schemas = right.schemas ∧ left.pathItemRefs = right.pathItemRefs := by
  constructor
  · intro h
    subst h
    exact ⟨rfl, rfl, rfl, rfl⟩
  · intro h
    rcases left with ⟨leftVersion, leftOperations, leftSchemas, leftPathRefs⟩
    rcases right with ⟨rightVersion, rightOperations, rightSchemas, rightPathRefs⟩
    simp_all

/-! ## Public theorems -/

/-- Headline claim: with no relaxation flags and evidence present, the gate
passes exactly when the two fingerprints are equal. -/
theorem zero_flag_pass_iff_fingerprints_equal
    (fromDoc toDoc : Fingerprint) :
    gatePass zeroFlags fromDoc toDoc false = true ↔ fromDoc = toDoc := by
  have hskewEq : skewFails zeroFlags fromDoc.version toDoc.version = false ↔
      fromDoc.version = toDoc.version := by
    unfold skewFails skewAccepted
    simp [zeroFlags]
  have hevidence : evidenceMissingFails false zeroFlags.skipEvidence = false := by
    simp [evidenceMissingFails]
  have hdriftEq : driftFails zeroFlags fromDoc toDoc = false ↔
      diffFingerprints fromDoc toDoc = [] := by
    unfold driftFails
    rw [deltasAllowed_zeroFlags]
    by_cases hd : diffFingerprints fromDoc toDoc = [] <;> simp [hd]
  rw [gatePass_eq_true_iff]
  constructor
  · intro h
    have hversionEq := hskewEq.mp h.1
    have hdeltas := hdriftEq.mp h.2.2
    have hparts := (diffFingerprints_eq_nil_iff fromDoc toDoc).mp hdeltas
    rw [fingerprint_eq_iff]
    exact ⟨hversionEq, hparts.1, hparts.2.1, hparts.2.2⟩
  · intro h
    rw [fingerprint_eq_iff] at h
    refine ⟨hskewEq.mpr h.1, hevidence, hdriftEq.mpr ?_⟩
    exact (diffFingerprints_eq_nil_iff fromDoc toDoc).mpr
      ⟨h.2.1, h.2.2.1, h.2.2.2⟩

/-- A rename (remove+add pair) passes only under both `--allow-added` and
`--allow-missing`. -/
theorem rename_needs_both_flags (flags : Flags) (oldName newName : Nat) :
    deltasAllowed flags (renameDeltas oldName newName) = true ↔
      flags.allowAdded = true ∧ flags.allowMissing = true := by
  simp [deltasAllowed, renameDeltas, deltaAllowed, classifyDelta, Bool.and_eq_true,
    and_comm]

/-- Conservation: every fingerprint delta is classified exactly once, so the
delta count equals added + missing + changed. -/
theorem every_delta_classified (fromDoc toDoc : Fingerprint) :
    let deltas := diffFingerprints fromDoc toDoc
    deltas.length =
      countClass .added deltas + countClass .missing deltas + countClass .changed deltas := by
  exact delta_count_conservation (diffFingerprints fromDoc toDoc)

/-- Missing evidence fails unless `--skip-evidence` is set. -/
theorem missing_evidence_fails (flags : Flags) (doc : Fingerprint) :
    gatePass flags doc doc true = false ↔ flags.skipEvidence = false := by
  have hsame : diffFingerprints doc doc = [] := by
    simp [diffFingerprints, diffOperationList, diffSchemaList, diffPathRefs]
  have hskew : skewFails flags doc.version doc.version = false := by
    simp [skewFails, skewAccepted]
  have hdrift : driftFails flags doc doc = false := by
    simp [driftFails, hsame, deltasAllowed]
  have htrueIff : gatePass flags doc doc true = true ↔ flags.skipEvidence = true := by
    rw [gatePass_eq_true_iff]
    constructor
    · intro h
      unfold evidenceMissingFails at h
      cases hs : flags.skipEvidence <;> simp [hs] at h ⊢
    · intro h
      refine ⟨hskew, ?_, hdrift⟩
      simp [evidenceMissingFails, h]
  cases hskip : flags.skipEvidence <;>
    cases hg : gatePass flags doc doc true <;>
    simp_all

/-- Version skew fails by default and is accepted only for the exact
directional version pair. -/
theorem skew_fails_by_default (flags : Flags) (doc : Fingerprint)
    (fromVersion toVersion : Nat) (hNe : fromVersion ≠ toVersion) :
    gatePass flags (withVersion doc fromVersion) (withVersion doc toVersion) false = true ↔
      flags.acceptSkew = some { fromVersion := fromVersion, toVersion := toVersion } := by
  have hsame : diffFingerprints (withVersion doc fromVersion) (withVersion doc toVersion) = [] := by
    simp [withVersion, diffFingerprints, diffOperationList, diffSchemaList, diffPathRefs]
  have hevidence : evidenceMissingFails false flags.skipEvidence = false := by
    simp [evidenceMissingFails]
  have hdrift : driftFails flags (withVersion doc fromVersion)
      (withVersion doc toVersion) = false := by
    simp [driftFails, hsame, deltasAllowed]
  have hskewEq : skewFails flags fromVersion toVersion = false ↔
      skewAccepted flags fromVersion toVersion = true := by
    unfold skewFails
    have hdec : decide (fromVersion ≠ toVersion) = true := by simp [hNe]
    rw [hdec]
    cases hacc : skewAccepted flags fromVersion toVersion <;> simp
  rw [gatePass_eq_true_iff]
  constructor
  · intro h
    have hAcc := hskewEq.mp h.1
    exact (skewAccepted_eq_true_iff flags fromVersion toVersion).mp hAcc
  · intro h
    refine ⟨hskewEq.mpr ?_, hevidence, hdrift⟩
    exact (skewAccepted_eq_true_iff flags fromVersion toVersion).mpr h

/-! ## The port's evidence must support its contract (issue #186) -/

/-- There is no gap exactly when the sidecar exists, supports every required
element, no checked citation is stale, and the sidecar is well formed. -/
theorem evidenceGap_eq_false_iff (evidence : PortEvidence) :
    evidenceGap evidence = false ↔
      evidence.present = true ∧
        (∀ element ∈ evidence.required, element ∈ evidence.covered) ∧
        staleElements evidence = [] ∧ evidence.malformed = [] := by
  simp [evidenceGap, uncovered, List.filter_eq_nil_iff, and_assoc]

/-- With no relaxation flags the gate passes exactly when both sidecars exist,
the port's evidence supports its contract, and the fingerprints are equal. -/
theorem port_gate_pass_iff (fromDoc toDoc : Fingerprint) (originalPresent : Bool)
    (evidence : PortEvidence) :
    portGatePass zeroFlags fromDoc toDoc originalPresent evidence = true ↔
      originalPresent = true ∧ evidenceGap evidence = false ∧ fromDoc = toDoc := by
  have hmissing : gatePass zeroFlags fromDoc toDoc true = false := by
    cases h : gatePass zeroFlags fromDoc toDoc true with
    | false => rfl
    | true => simp [gatePass_eq_true_iff, evidenceMissingFails, zeroFlags] at h
  unfold portGatePass
  cases originalPresent <;> cases evidenceGap evidence <;>
    simp [zero_flag_pass_iff_fingerprints_equal, hmissing]

/-- Any evidence gap fails the gate unless `--skip-evidence` is set, whatever
the other flags allow. -/
theorem evidence_gap_fails (flags : Flags) (fromDoc toDoc : Fingerprint)
    (originalPresent : Bool) (evidence : PortEvidence)
    (hskip : flags.skipEvidence = false) (hgap : evidenceGap evidence = true) :
    portGatePass flags fromDoc toDoc originalPresent evidence = false := by
  cases hpass : portGatePass flags fromDoc toDoc originalPresent evidence with
  | false => rfl
  | true =>
    have h := ((gatePass_eq_true_iff _ _ _ _).mp hpass).2.1
    simp [evidenceMissingFails, hskip, hgap] at h

/-- Issue #186, empty sidecar: a contract with any element that needs
evidence cannot pass on an `evidence.json` that supports nothing. -/
theorem empty_evidence_fails (flags : Flags) (fromDoc toDoc : Fingerprint)
    (originalPresent present : Bool) (element : Nat) (rest : List Nat)
    (stale : Option (List Nat)) (malformed : List Nat) (hskip : flags.skipEvidence = false) :
    portGatePass flags fromDoc toDoc originalPresent
      ⟨present, element :: rest, [], stale, malformed⟩ = false := by
  apply evidence_gap_fails _ _ _ _ _ hskip
  simp [evidenceGap, uncovered]

/-- Issue #186, copied sidecar: when the port's source is checked, one stale
citation fails the gate even if every element has an entry. -/
theorem stale_evidence_fails (flags : Flags) (fromDoc toDoc : Fingerprint)
    (originalPresent present : Bool) (required covered : List Nat) (element : Nat)
    (rest malformed : List Nat) (hskip : flags.skipEvidence = false) :
    portGatePass flags fromDoc toDoc originalPresent
      ⟨present, required, covered, some (element :: rest), malformed⟩ = false := by
  apply evidence_gap_fails _ _ _ _ _ hskip
  simp [evidenceGap, staleElements]

/-- A sidecar with a structural problem fails the gate whether or not the
port's source was given. -/
theorem malformed_evidence_fails (flags : Flags) (fromDoc toDoc : Fingerprint)
    (originalPresent : Bool) (evidence : PortEvidence)
    (hskip : flags.skipEvidence = false) (hbad : evidence.malformed ≠ []) :
    portGatePass flags fromDoc toDoc originalPresent evidence = false := by
  apply evidence_gap_fails _ _ _ _ _ hskip
  simp [evidenceGap, hbad]

/-- Checking the port's source can only make the gate stricter. -/
theorem source_check_only_tightens (flags : Flags) (fromDoc toDoc : Fingerprint)
    (originalPresent : Bool) (evidence : PortEvidence)
    (h : portGatePass flags fromDoc toDoc originalPresent evidence = true) :
    portGatePass flags fromDoc toDoc originalPresent { evidence with stale := none } = true := by
  unfold portGatePass at *
  rw [gatePass_eq_true_iff] at *
  refine ⟨h.1, ?_, h.2.2⟩
  have hev := h.2.1
  cases hskip : flags.skipEvidence
  · simp only [evidenceMissingFails, hskip, Bool.not_false, Bool.and_true,
      Bool.or_eq_false_iff, evidenceGap, uncovered, staleElements] at hev ⊢
    simp_all
  · simp [evidenceMissingFails]

end Nasca.PortGate
