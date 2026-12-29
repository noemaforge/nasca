/-
# CLI port-gate decision model

Models the port-gate decision core for CLI contracts (issue #217): scoping
fingerprints to a subset of command paths, checking CLI evidence coverage and
staleness, applying delta relaxation flags, enforcing failure priority
(`skew > missing evidence > structural drift`) with distinct exit codes
(`5`, `4`, `3`, `0`), and proving zero-flag soundness.

## Abstractions

* Reuses `Nasca.PortGate`'s `Flags`, `VersionPair`, `PortFailureClass`,
  `PortGrade`, `classifyDelta`, `evidenceMissingFails`, `skewFails`,
  `exitCodeFor`, `GateDecision`, and `decideGate`.
* `CliPortEvidence` tracks opaque `Nat` contract elements that are `required`,
  `covered`, and `stale`; `Option CliPortEvidence` represents whether evidence
  is present (`some`) or missing (`none`).
* `scopeCliFingerprint` restricts `commands` to a given list of command paths
  when `scope = some paths`.
* `cliPortGatePass` evaluates skew, evidence, and scoped structural drift into
  a `GateDecision`.

## Boundary

Not modelled here: reading CLI manifests or sidecars from disk, computing
element hashes, parsing CLI flags, or formatting terminal/SARIF reports. Those
belong to Rust; this file proves the finite decision core.
-/
import NascaProofs.CliFingerprint
import NascaProofs.PortGate

namespace Nasca.CliPortGate

open Nasca.Fingerprint (DeltaClass)
open Nasca.CliContract
open Nasca.CliFingerprint
open Nasca.PortGate

/-- Evidence summary for a CLI port: required contract elements, covered
elements, and stale citations. -/
structure CliPortEvidence where
  required : List Nat
  covered : List Nat
  stale : List Nat
  deriving DecidableEq, Repr

/-- Scope a CLI fingerprint to the commands whose `path` is in `scope`;
`none` retains the full fingerprint. -/
def scopeCliFingerprint (scope : Option (List (List Nat)))
    (fp : CliFingerprint) : CliFingerprint :=
  match scope with
  | none => fp
  | some paths =>
    { fp with commands := fp.commands.filter (fun cmd => paths.contains cmd.path) }

/-- Whether a single CLI delta is allowed under the active relaxation flags. -/
def cliDeltaAllowed (flags : Flags) (delta : CliDelta) : Bool :=
  (classifyDelta flags delta.deltaClass).allowed

/-- Whether every CLI delta is allowed under the active relaxation flags. -/
def cliDeltasAllowed (flags : Flags) (deltas : List CliDelta) : Bool :=
  deltas.all (fun delta => cliDeltaAllowed flags delta)

/-- Whether CLI structural drift fails under `flags`. -/
def cliDriftFails (flags : Flags) (fromDoc toDoc : CliFingerprint) : Bool :=
  !(cliDeltasAllowed flags (diffCliFingerprints fromDoc toDoc))

/-- Required CLI elements not present in `evidence.covered`. -/
def cliUncovered (evidence : CliPortEvidence) : List Nat :=
  evidence.required.filter (fun element => !evidence.covered.contains element)

/-- Whether CLI evidence is absent or fails to support the contract. -/
def cliEvidenceGap : Option CliPortEvidence → Bool
  | none => true
  | some evidence => !(cliUncovered evidence).isEmpty || !evidence.stale.isEmpty

/-- Evaluate the CLI port gate under `flags` and optional command-path `scope`,
returning the full `GateDecision` (`failureClass`, `exitCode`, `passed`). -/
def cliPortGatePass (flags : Flags) (scope : Option (List (List Nat)))
    (fromDoc toDoc : CliFingerprint) (evidence : Option CliPortEvidence) :
    GateDecision :=
  let scopedFrom := scopeCliFingerprint scope fromDoc
  let scopedTo := scopeCliFingerprint scope toDoc
  let skewFailed := skewFails flags scopedFrom.version scopedTo.version
  let evidenceFailed := evidenceMissingFails (cliEvidenceGap evidence) flags.skipEvidence
  let driftFailed := cliDriftFails flags scopedFrom scopedTo
  decideGate skewFailed evidenceFailed driftFailed

/-- Count CLI deltas of a given `DeltaClass`. -/
def countCliClass (deltaClass : DeltaClass) : List CliDelta → Nat
  | [] => 0
  | delta :: rest =>
    (if delta.deltaClass = deltaClass then 1 else 0) + countCliClass deltaClass rest

/-! ## Supporting lemmas -/

theorem scopeCliFingerprint_version (scope : Option (List (List Nat)))
    (fp : CliFingerprint) :
    (scopeCliFingerprint scope fp).version = fp.version := by
  cases scope <;> rfl

theorem cliDeltasAllowed_zeroFlags (deltas : List CliDelta) :
    cliDeltasAllowed zeroFlags deltas = deltas.isEmpty := by
  cases deltas with
  | nil => rfl
  | cons delta rest =>
    rcases delta with ⟨deltaClass, target⟩
    cases deltaClass <;>
      simp [cliDeltasAllowed, cliDeltaAllowed, classifyDelta, zeroFlags]

theorem cliEvidenceGap_eq_false_iff (evidence : Option CliPortEvidence) :
    cliEvidenceGap evidence = false ↔
      ∃ ev, evidence = some ev ∧
        (∀ element ∈ ev.required, element ∈ ev.covered) ∧
        ev.stale = [] := by
  cases evidence with
  | none =>
    simp [cliEvidenceGap]
  | some ev =>
    simp [cliEvidenceGap, cliUncovered, List.filter_eq_nil_iff]

theorem scopeCliFingerprint_mem_iff (paths : List (List Nat))
    (fp : CliFingerprint) (cmd : CommandView) :
    cmd ∈ (scopeCliFingerprint (some paths) fp).commands ↔
      cmd ∈ fp.commands ∧ cmd.path ∈ paths := by
  simp [scopeCliFingerprint]

theorem cli_delta_count_conservation (deltas : List CliDelta) :
    deltas.length =
      countCliClass .added deltas + countCliClass .missing deltas +
        countCliClass .changed deltas := by
  induction deltas with
  | nil => rfl
  | cons delta rest ih =>
    rcases delta with ⟨deltaClass, target⟩
    cases deltaClass <;> simp [countCliClass] at ih ⊢ <;> omega

private theorem decideGate_passed_iff (skewFailed evidenceFailed driftFailed : Bool) :
    (decideGate skewFailed evidenceFailed driftFailed).passed = true ↔
      skewFailed = false ∧ evidenceFailed = false ∧ driftFailed = false := by
  unfold decideGate decideFailure exitCodeFor
  cases skewFailed <;> cases evidenceFailed <;> cases driftFailed <;> simp

/-! ## Public theorems -/

/-- Headline claim: with no relaxation flags and no scope restriction, the CLI
port gate passes iff versions equal, fingerprints equal, and evidence is present
with every required element covered and no stale citations. -/
theorem cli_zero_flag_pass_iff (fromDoc toDoc : CliFingerprint)
    (evidence : Option CliPortEvidence) :
    (cliPortGatePass zeroFlags none fromDoc toDoc evidence).passed = true ↔
      fromDoc.version = toDoc.version ∧
      fromDoc = toDoc ∧
      ∃ ev, evidence = some ev ∧
        (∀ element ∈ ev.required, element ∈ ev.covered) ∧
        ev.stale = [] := by
  have hskewEq : skewFails zeroFlags fromDoc.version toDoc.version = false ↔
      fromDoc.version = toDoc.version := by
    unfold skewFails skewAccepted
    simp [zeroFlags]
  have hevEq : evidenceMissingFails (cliEvidenceGap evidence) zeroFlags.skipEvidence = false ↔
      cliEvidenceGap evidence = false := by
    simp [evidenceMissingFails, zeroFlags]
  have hdriftEq : cliDriftFails zeroFlags fromDoc toDoc = false ↔
      diffCliFingerprints fromDoc toDoc = [] := by
    unfold cliDriftFails
    rw [cliDeltasAllowed_zeroFlags]
    by_cases hd : diffCliFingerprints fromDoc toDoc = [] <;> simp [hd]
  unfold cliPortGatePass scopeCliFingerprint
  rw [decideGate_passed_iff, hskewEq, hevEq, cliEvidenceGap_eq_false_iff, hdriftEq]
  constructor
  · rintro ⟨hver, hev, hdiff⟩
    exact ⟨hver, (cli_diff_nil_iff_eq fromDoc toDoc hver).mp hdiff, hev⟩
  · rintro ⟨hver, heq, hev⟩
    exact ⟨hver, hev, (cli_diff_nil_iff_eq fromDoc toDoc hver).mpr heq⟩

/-- Priority 1: version skew always takes precedence over evidence gaps and
structural drift, producing failure class `.fingerprintSkew` and exit code `5`. -/
theorem cli_skew_priority (flags : Flags) (scope : Option (List (List Nat)))
    (fromDoc toDoc : CliFingerprint) (evidence : Option CliPortEvidence)
    (hskew : skewFails flags fromDoc.version toDoc.version = true) :
    cliPortGatePass flags scope fromDoc toDoc evidence =
      { failureClass := some .fingerprintSkew, exitCode := 5, passed := false } := by
  unfold cliPortGatePass
  dsimp only
  rw [scopeCliFingerprint_version, scopeCliFingerprint_version, hskew]
  simp [decideGate, decideFailure, exitCodeFor]

/-- Priority 2: when versions are accepted, an evidence gap takes precedence
over structural drift, producing failure class `.missingEvidence` and exit
code `4`. -/
theorem cli_evidence_priority (flags : Flags) (scope : Option (List (List Nat)))
    (fromDoc toDoc : CliFingerprint) (evidence : Option CliPortEvidence)
    (hnoSkew : skewFails flags fromDoc.version toDoc.version = false)
    (hev : evidenceMissingFails (cliEvidenceGap evidence) flags.skipEvidence = true) :
    cliPortGatePass flags scope fromDoc toDoc evidence =
      { failureClass := some .missingEvidence, exitCode := 4, passed := false } := by
  unfold cliPortGatePass
  dsimp only
  rw [scopeCliFingerprint_version, scopeCliFingerprint_version, hnoSkew, hev]
  simp [decideGate, decideFailure, exitCodeFor]

/-- Priority 3: when versions and evidence pass, disallowed structural drift
produces failure class `.structuralDrift` and exit code `3`. -/
theorem cli_drift_exit_code (flags : Flags) (scope : Option (List (List Nat)))
    (fromDoc toDoc : CliFingerprint) (evidence : Option CliPortEvidence)
    (hnoSkew : skewFails flags fromDoc.version toDoc.version = false)
    (hnoEv : evidenceMissingFails (cliEvidenceGap evidence) flags.skipEvidence = false)
    (hdrift : cliDriftFails flags (scopeCliFingerprint scope fromDoc)
      (scopeCliFingerprint scope toDoc) = true) :
    cliPortGatePass flags scope fromDoc toDoc evidence =
      { failureClass := some .structuralDrift, exitCode := 3, passed := false } := by
  unfold cliPortGatePass
  dsimp only
  rw [scopeCliFingerprint_version, scopeCliFingerprint_version, hnoSkew, hnoEv, hdrift]
  simp [decideGate, decideFailure, exitCodeFor]

/-- Scoped subset soundness: adding an out-of-scope command does not affect
the scoped CLI port gate decision. -/
theorem cli_scoped_subset_sound (flags : Flags) (paths : List (List Nat))
    (fromDoc toDoc : CliFingerprint) (evidence : Option CliPortEvidence)
    (cmd : CommandView) (hout : cmd.path ∉ paths) :
    cliPortGatePass flags (some paths) fromDoc
      { toDoc with commands := cmd :: toDoc.commands } evidence =
      cliPortGatePass flags (some paths) fromDoc toDoc evidence := by
  have hscope :
      scopeCliFingerprint (some paths) { toDoc with commands := cmd :: toDoc.commands } =
        scopeCliFingerprint (some paths) toDoc := by
    simp [scopeCliFingerprint, hout]
  unfold cliPortGatePass
  dsimp only
  rw [hscope]

/-- Scoped gate equivalence: two target fingerprints that agree on version,
name, config, and in-scope commands always produce identical scoped gate
decisions. -/
theorem cli_scoped_commands_only (flags : Flags) (paths : List (List Nat))
    (fromDoc toDoc toDoc' : CliFingerprint) (evidence : Option CliPortEvidence)
    (hver : toDoc.version = toDoc'.version)
    (hname : toDoc.name = toDoc'.name)
    (hcfg : toDoc.config = toDoc'.config)
    (hcmds : toDoc.commands.filter (fun c => paths.contains c.path) =
      toDoc'.commands.filter (fun c => paths.contains c.path)) :
    cliPortGatePass flags (some paths) fromDoc toDoc evidence =
      cliPortGatePass flags (some paths) fromDoc toDoc' evidence := by
  have hscope :
      scopeCliFingerprint (some paths) toDoc = scopeCliFingerprint (some paths) toDoc' := by
    rcases toDoc with ⟨v1, n1, c1, cfg1⟩
    rcases toDoc' with ⟨v2, n2, c2, cfg2⟩
    simp only [scopeCliFingerprint, CliFingerprint.mk.injEq]
    exact ⟨hver, hname, hcmds, hcfg⟩
  unfold cliPortGatePass
  dsimp only
  rw [hscope]

/-- Missing evidence fails the CLI port gate whenever `--skip-evidence` is false. -/
theorem cli_missing_evidence_fails (flags : Flags) (scope : Option (List (List Nat)))
    (fromDoc toDoc : CliFingerprint) (hskip : flags.skipEvidence = false) :
    (cliPortGatePass flags scope fromDoc toDoc none).passed = false := by
  cases h : (cliPortGatePass flags scope fromDoc toDoc none).passed with
  | false => rfl
  | true =>
    unfold cliPortGatePass at h
    have hev := (decideGate_passed_iff _ _ _).mp h |>.2.1
    simp [evidenceMissingFails, cliEvidenceGap, hskip] at hev

/-- Any stale citation fails the CLI port gate whenever `--skip-evidence` is false. -/
theorem cli_stale_evidence_fails (flags : Flags) (scope : Option (List (List Nat)))
    (fromDoc toDoc : CliFingerprint) (ev : CliPortEvidence)
    (hskip : flags.skipEvidence = false) (hstale : ev.stale ≠ []) :
    (cliPortGatePass flags scope fromDoc toDoc (some ev)).passed = false := by
  cases h : (cliPortGatePass flags scope fromDoc toDoc (some ev)).passed with
  | false => rfl
  | true =>
    unfold cliPortGatePass at h
    have hev := (decideGate_passed_iff _ _ _).mp h |>.2.1
    simp [evidenceMissingFails, cliEvidenceGap, hskip, hstale] at hev

/-- Any uncovered required element fails the CLI port gate whenever
`--skip-evidence` is false. -/
theorem cli_uncovered_evidence_fails (flags : Flags) (scope : Option (List (List Nat)))
    (fromDoc toDoc : CliFingerprint) (ev : CliPortEvidence) (element : Nat)
    (hskip : flags.skipEvidence = false)
    (hreq : element ∈ ev.required) (huncov : element ∉ ev.covered) :
    (cliPortGatePass flags scope fromDoc toDoc (some ev)).passed = false := by
  have hgap : cliEvidenceGap (some ev) = true := by
    cases hg : cliEvidenceGap (some ev) with
    | true => rfl
    | false =>
      rcases (cliEvidenceGap_eq_false_iff (some ev)).mp hg with ⟨ev', heq, hcov, _⟩
      injection heq with hevEq
      subst hevEq
      exact absurd (hcov element hreq) huncov
  cases h : (cliPortGatePass flags scope fromDoc toDoc (some ev)).passed with
  | false => rfl
  | true =>
    unfold cliPortGatePass at h
    have hev := (decideGate_passed_iff _ _ _).mp h |>.2.1
    simp [evidenceMissingFails, hgap, hskip] at hev

end Nasca.CliPortGate
