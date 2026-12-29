/-
# File-format contract model

Models the pure contract representation, deterministic canonicalization and
fingerprinting, classified structural diffing, normalized artifact comparison
(including subtitle cue tolerance), and port-gate precedence for golden and
structured file-format verification (issue #223).

## Abstractions

* Artifact IDs, ignored path IDs, required field IDs, normalized content
  digests, cue text digests, and evidence element IDs are opaque `Nat`s.
* `FileFormatKind` covers the seven supported artifact formats: JSON, YAML,
  TOML, SRT, VTT, wire text, and raw bytes.
* `modelFileFingerprint` canonically sorts and deduplicates `ignorePathIds`
  and `requiredFields` within each `ArtifactSpec`, and deduplicates (keep-first
  per `id`) and sorts `artifacts` strictly ascending by `id`.
* `modelDiffFileFingerprints` classifies artifact additions/removals and
  per-artifact format, normalization policy, schema, golden, and required-field
  changes into `FileDelta` items using `Nasca.Fingerprint.DeltaClass`.
* `modelCompareArtifactStatus` compares observed original and ported artifact
  statuses under a `NormalizePolicy` (including symmetric `timestampToleranceMs`
  matching for SRT/VTT cue lists), emitting `FileViolationKind`s.
* `modelFilePortGate` reuses `Nasca.PortGate` to enforce failure priority
  `version skew (5) > missing/stale evidence (4) > structural/golden/schema drift (3) > pass (0)`.

## Boundary

Not modelled here: filesystem I/O, JSON/YAML/TOML/SRT/VTT parsing, canonical
serialization, BOM stripping, line-ending normalization, JSON Schema
evaluation, or SHA-256 hashing. Those stay in Rust; this file proves the
finite canonicalization, diff, comparison, and port-gate invariants over the
extracted model.
-/
import NascaProofs.Fingerprint
import NascaProofs.PortGate

namespace Nasca.FileContract

open Nasca.Fingerprint (DeltaClass)
open Nasca.PortGate

/-! ## Contract, delta, violation, and evidence types -/

/-- Supported file artifact formats for golden and structured contract checks. -/
inductive FileFormatKind
  | json
  | yaml
  | toml
  | srt
  | vtt
  | wireText
  | rawBytes
  deriving DecidableEq, Repr

/-- Deterministic normalization policy applied before comparing file artifacts. -/
structure NormalizePolicy where
  sortKeys : Bool
  normalizeNewlines : Bool
  trimTrailingWhitespace : Bool
  stripBom : Bool
  ignorePathIds : List Nat
  timestampToleranceMs : Nat
  deriving DecidableEq, Repr

/-- Specification of one file artifact in a file-format contract. -/
structure ArtifactSpec where
  id : Nat
  format : FileFormatKind
  policy : NormalizePolicy
  hasSchema : Bool
  hasGolden : Bool
  requiredFields : List Nat
  deriving DecidableEq, Repr

/-- Top-level file-format contract specification (and canonical fingerprint). -/
structure FileContractSpec where
  version : Nat
  artifacts : List ArtifactSpec
  deriving DecidableEq, Repr

/-- Target element identified by a file-format structural delta. -/
inductive FileDeltaTarget
  | artifact (artifactId : Nat)
  | format (artifactId : Nat)
  | normalizePolicy (artifactId : Nat)
  | schema (artifactId : Nat)
  | golden (artifactId : Nat)
  | requiredField (artifactId : Nat) (fieldId : Nat)
  deriving DecidableEq, Repr

/-- One structural delta between two file-format contract fingerprints. -/
structure FileDelta where
  deltaClass : DeltaClass
  target : FileDeltaTarget
  deriving DecidableEq, Repr

/-- Violation kinds emitted when verifying or differentially comparing
structured/golden file artifacts. -/
inductive FileViolationKind
  | missingFile
  | extraFile
  | parseError
  | schemaViolation
  | contentDrift
  | cueCountMismatch
  | cueTimestampDrift
  | cueTextDrift
  deriving DecidableEq, Repr

/-- One normalized subtitle cue (SRT/VTT) with start/end timestamps in ms
and a canonicalized text digest. -/
structure SubtitleCue where
  startMs : Nat
  endMs : Nat
  textHash : Nat
  deriving DecidableEq, Repr

/-- Normalized status snapshot of an observed file artifact. -/
structure ArtifactStatus where
  present : Bool
  parseOk : Bool
  schemaOk : Bool
  contentHash : Nat
  cues : Option (List SubtitleCue)
  deriving DecidableEq, Repr

/-- Evidence summary for a file-format contract port: required element IDs,
covered IDs, and stale citations. -/
structure FilePortEvidence where
  required : List Nat
  covered : List Nat
  stale : List Nat
  deriving DecidableEq, Repr

/-! ## Canonicalization and fingerprinting -/

/-- Insert a `Nat` into a strictly ascending list, dropping duplicates. -/
def insertNatUnique (x : Nat) : List Nat → List Nat
  | [] => [x]
  | head :: tail =>
    if x < head then x :: head :: tail
    else if head < x then head :: insertNatUnique x tail
    else head :: tail

/-- Canonically sort ascending and deduplicate a list of `Nat`s. -/
def canonicalNatList (xs : List Nat) : List Nat :=
  xs.foldl (fun acc x => insertNatUnique x acc) []

/-- Canonicalize a `NormalizePolicy` by sorting and deduplicating
`ignorePathIds`. -/
def canonicalPolicy (policy : NormalizePolicy) : NormalizePolicy :=
  { policy with ignorePathIds := canonicalNatList policy.ignorePathIds }

/-- Canonicalize an `ArtifactSpec` by canonicalizing its policy and
sorting/deduplicating `requiredFields`. -/
def canonicalArtifact (art : ArtifactSpec) : ArtifactSpec :=
  { art with
    policy := canonicalPolicy art.policy,
    requiredFields := canonicalNatList art.requiredFields }

/-- Insert an `ArtifactSpec` into a list strictly sorted by ascending `id`,
keeping the existing (earlier) entry on duplicate `id`. -/
def insertArtifact (item : ArtifactSpec) : List ArtifactSpec → List ArtifactSpec
  | [] => [item]
  | head :: tail =>
    if item.id < head.id then item :: head :: tail
    else if head.id < item.id then head :: insertArtifact item tail
    else head :: tail

/-- Canonically deduplicate (keep first entry per artifact `id`) and sort
artifact specifications by ascending `id`, canonicalizing each artifact. -/
def canonicalArtifacts (artifacts : List ArtifactSpec) : List ArtifactSpec :=
  artifacts.foldl (fun acc a => insertArtifact (canonicalArtifact a) acc) []

/-- Build the canonical structural fingerprint of a file-format contract. -/
def modelFileFingerprint (spec : FileContractSpec) : FileContractSpec :=
  { version := spec.version,
    artifacts := canonicalArtifacts spec.artifacts }

/-- Strictly increasing order on `List Nat`. -/
def StrictlySortedNat : List Nat → Prop
  | [] => True
  | head :: tail =>
    (∀ x ∈ tail, head < x) ∧ StrictlySortedNat tail

/-- Strictly increasing order on `List ArtifactSpec` by `id`. -/
def StrictlySortedById : List ArtifactSpec → Prop
  | [] => True
  | head :: tail =>
    (∀ a ∈ tail, head.id < a.id) ∧ StrictlySortedById tail

/-- Artifact IDs uniquely identify artifacts in a list. -/
def ArtifactIdsUnique (artifacts : List ArtifactSpec) : Prop :=
  ∀ a ∈ artifacts, ∀ b ∈ artifacts, a.id = b.id → a = b

/-! ## Structural file-contract diffing -/

/-- Whether an artifact `id` appears in an artifact list. -/
def hasArtifactId (id : Nat) : List ArtifactSpec → Bool
  | [] => false
  | a :: rest =>
    if a.id = id then true else hasArtifactId id rest

/-- First artifact matching `id`. -/
def findArtifactById (id : Nat) : List ArtifactSpec → Option ArtifactSpec
  | [] => none
  | a :: rest =>
    if a.id = id then some a else findArtifactById id rest

/-- Diff a boolean presence flag (`false -> true` is `.added`,
`true -> false` is `.missing`). -/
def diffPresenceFlag (target : FileDeltaTarget) (fromFlag toFlag : Bool) : List FileDelta :=
  if fromFlag = toFlag then []
  else if toFlag then [{ deltaClass := .added, target := target }]
  else [{ deltaClass := .missing, target := target }]

/-- Unfiltered diff of `requiredFields` for one artifact. -/
def diffRequiredFieldsBase (artifactId : Nat) (fromFields toFields : List Nat) :
    List FileDelta :=
  let missing :=
    (fromFields.filter (fun f => !toFields.contains f)).map
      (fun f => { deltaClass := .missing, target := .requiredField artifactId f })
  let added :=
    (toFields.filter (fun f => !fromFields.contains f)).map
      (fun f => { deltaClass := .added, target := .requiredField artifactId f })
  missing ++ added

/-- Diff `requiredFields` for one artifact with a non-empty fallback when lists
differ only by order or duplicates. -/
def diffRequiredFields (artifactId : Nat) (fromFields toFields : List Nat) :
    List FileDelta :=
  if fromFields = toFields then []
  else
    let base := diffRequiredFieldsBase artifactId fromFields toFields
    if base.isEmpty then
      [{ deltaClass := .changed, target := .requiredField artifactId 0 }]
    else base

/-- Diff two artifacts sharing the same `id` field by field. -/
def diffArtifact (fromArt toArt : ArtifactSpec) : List FileDelta :=
  let dFormat :=
    if fromArt.format = toArt.format then []
    else [{ deltaClass := .changed, target := .format fromArt.id }]
  let dPolicy :=
    if fromArt.policy = toArt.policy then []
    else [{ deltaClass := .changed, target := .normalizePolicy fromArt.id }]
  let dSchema := diffPresenceFlag (.schema fromArt.id) fromArt.hasSchema toArt.hasSchema
  let dGolden := diffPresenceFlag (.golden fromArt.id) fromArt.hasGolden toArt.hasGolden
  let dFields := diffRequiredFields fromArt.id fromArt.requiredFields toArt.requiredFields
  dFormat ++ dPolicy ++ dSchema ++ dGolden ++ dFields

/-- Unfiltered artifact list diff body: missing, added, and modified artifacts. -/
def artifactDiffBase (fromArts toArts : List ArtifactSpec) : List FileDelta :=
  let missing :=
    (fromArts.filter (fun a => !hasArtifactId a.id toArts)).map
      (fun a => { deltaClass := .missing, target := .artifact a.id })
  let added :=
    (toArts.filter (fun a => !hasArtifactId a.id fromArts)).map
      (fun a => { deltaClass := .added, target := .artifact a.id })
  let changed :=
    fromArts.flatMap fun a =>
      match findArtifactById a.id toArts with
      | none => []
      | some candidate => diffArtifact a candidate
  missing ++ added ++ changed

/-- Diff two artifact lists with a non-empty fallback when lists differ only by
order or duplicates. -/
def diffArtifacts (fromArts toArts : List ArtifactSpec) : List FileDelta :=
  if fromArts = toArts then []
  else
    let base := artifactDiffBase fromArts toArts
    if base.isEmpty then [{ deltaClass := .changed, target := .artifact 0 }]
    else base

/-- Diff two file-format contract fingerprints deterministically into
classified `FileDelta`s. -/
def modelDiffFileFingerprints (fromFp toFp : FileContractSpec) : List FileDelta :=
  diffArtifacts fromFp.artifacts toFp.artifacts

/-- Count file deltas of a given `DeltaClass`. -/
def countFileClass (deltaClass : DeltaClass) : List FileDelta → Nat
  | [] => 0
  | delta :: rest =>
    (if delta.deltaClass = deltaClass then 1 else 0) + countFileClass deltaClass rest

/-! ## Normalized artifact status comparison -/

/-- Symmetric absolute difference between two natural numbers. -/
def natAbsDiff (a b : Nat) : Nat :=
  if a ≤ b then b - a else a - b

/-- Whether two timestamps in milliseconds agree within `toleranceMs`. -/
def withinTolerance (toleranceMs a b : Nat) : Bool :=
  decide (natAbsDiff a b ≤ toleranceMs)

/-- Compare two aligned subtitle cues under `toleranceMs`. -/
def compareCue (toleranceMs : Nat) (orig port : SubtitleCue) : List FileViolationKind :=
  let vTime :=
    if withinTolerance toleranceMs orig.startMs port.startMs &&
       withinTolerance toleranceMs orig.endMs port.endMs then []
    else [.cueTimestampDrift]
  let vText :=
    if orig.textHash = port.textHash then []
    else [.cueTextDrift]
  vTime ++ vText

/-- Compare two subtitle cue lists element-by-element under `toleranceMs`. -/
def compareCueLists (toleranceMs : Nat) :
    List SubtitleCue → List SubtitleCue → List FileViolationKind
  | [], [] => []
  | [], _ :: _ => [.cueCountMismatch]
  | _ :: _, [] => [.cueCountMismatch]
  | o :: os, p :: ps => compareCue toleranceMs o p ++ compareCueLists toleranceMs os ps

/-- Swap directional missing/extra file violations while fixing all symmetric
violation kinds. -/
def flipFileViolation : FileViolationKind → FileViolationKind
  | .missingFile => .extraFile
  | .extraFile => .missingFile
  | v => v

/-- Compare observed original and ported artifact statuses under `policy`,
returning all detected `FileViolationKind`s (`[]` means normalized match). -/
def modelCompareArtifactStatus (policy : NormalizePolicy)
    (orig port : ArtifactStatus) : List FileViolationKind :=
  match orig.present, port.present with
  | false, false => []
  | true, false => [.missingFile]
  | false, true => [.extraFile]
  | true, true =>
    let vParse := if orig.parseOk && port.parseOk then [] else [.parseError]
    let vSchema := if orig.schemaOk && port.schemaOk then [] else [.schemaViolation]
    let vBody :=
      if orig.parseOk && port.parseOk then
        match orig.cues, port.cues with
        | some oc, some pc => compareCueLists policy.timestampToleranceMs oc pc
        | none, none => if orig.contentHash = port.contentHash then [] else [.contentDrift]
        | _, _ => [.contentDrift]
      else []
    vParse ++ vSchema ++ vBody

/-! ## File-format port gate -/

/-- Whether a single file-contract delta is allowed under `flags`. -/
def fileDeltaAllowed (flags : Flags) (delta : FileDelta) : Bool :=
  (classifyDelta flags delta.deltaClass).allowed

/-- Whether every file-contract delta is allowed under `flags`. -/
def fileDeltasAllowed (flags : Flags) (deltas : List FileDelta) : Bool :=
  deltas.all (fun delta => fileDeltaAllowed flags delta)

/-- Whether a single file violation is allowed under `flags`. Only `extraFile`
(under `allowAdded`) and `missingFile` (under `allowMissing`) may be relaxed;
parse, schema, content, and cue drift violations always fail. -/
def fileViolationAllowed (flags : Flags) : FileViolationKind → Bool
  | .extraFile => flags.allowAdded
  | .missingFile => flags.allowMissing
  | _ => false

/-- Whether every file violation is allowed under `flags`. -/
def fileViolationsAllowed (flags : Flags) (violations : List FileViolationKind) : Bool :=
  violations.all (fun v => fileViolationAllowed flags v)

/-- Whether structural, golden, or schema drift fails under `flags`. -/
def fileDriftFails (flags : Flags) (fromFp toFp : FileContractSpec)
    (violations : List FileViolationKind) : Bool :=
  !(fileDeltasAllowed flags (modelDiffFileFingerprints fromFp toFp)) ||
    !(fileViolationsAllowed flags violations)

/-- Required file-contract elements not present in `evidence.covered`. -/
def fileUncovered (evidence : FilePortEvidence) : List Nat :=
  evidence.required.filter (fun element => !evidence.covered.contains element)

/-- Whether file-contract evidence is absent or fails to support the contract. -/
def fileEvidenceGap : Option FilePortEvidence → Bool
  | none => true
  | some ev => !(fileUncovered ev).isEmpty || !ev.stale.isEmpty

/-- Evaluate the file-format port gate under `flags`, enforcing precedence
`version skew (5) > missing/stale evidence (4) > structural/golden/schema drift (3) > pass (0)`. -/
def modelFilePortGate (flags : Flags) (fromFp toFp : FileContractSpec)
    (evidence : Option FilePortEvidence) (violations : List FileViolationKind) :
    GateDecision :=
  let skewFailed := skewFails flags fromFp.version toFp.version
  let evidenceFailed := evidenceMissingFails (fileEvidenceGap evidence) flags.skipEvidence
  let driftFailed := fileDriftFails flags fromFp toFp violations
  decideGate skewFailed evidenceFailed driftFailed

/-! ## Private supporting lemmas: Nat canonicalization -/

private theorem mem_insertNatUnique_iff (x y : Nat) (acc : List Nat) :
    y ∈ insertNatUnique x acc ↔ y = x ∨ y ∈ acc := by
  induction acc with
  | nil => simp [insertNatUnique]
  | cons head tail ih =>
    unfold insertNatUnique
    by_cases h1 : x < head
    · simp [h1]
    · simp only [h1, ite_false]
      by_cases h2 : head < x
      · simp [h2, ih, or_left_comm]
      · simp only [h2, ite_false]
        have heq : x = head := by omega
        subst heq
        simp

private theorem insertNatUnique_strictlySorted (x : Nat) :
    ∀ acc : List Nat, StrictlySortedNat acc →
      StrictlySortedNat (insertNatUnique x acc) := by
  intro acc
  induction acc with
  | nil =>
    intro _
    simp [insertNatUnique, StrictlySortedNat]
  | cons head tail ih =>
    intro hsorted
    rcases hsorted with ⟨hhead, htail⟩
    unfold insertNatUnique
    by_cases h1 : x < head
    · simp only [h1, ite_true]
      unfold StrictlySortedNat
      constructor
      · intro y hy
        rcases List.mem_cons.mp hy with rfl | hyTail
        · exact h1
        · exact Nat.lt_trans h1 (hhead y hyTail)
      · exact ⟨hhead, htail⟩
    · simp only [h1, ite_false]
      by_cases h2 : head < x
      · simp only [h2, ite_true]
        unfold StrictlySortedNat
        constructor
        · intro y hy
          rcases (mem_insertNatUnique_iff x y tail).mp hy with rfl | hyTail
          · exact h2
          · exact hhead y hyTail
        · exact ih htail
      · simp only [h2, ite_false]
        exact ⟨hhead, htail⟩

private theorem foldl_insertNatUnique_strictlySorted :
    ∀ (xs acc : List Nat), StrictlySortedNat acc →
      StrictlySortedNat (xs.foldl (fun a x => insertNatUnique x a) acc) := by
  intro xs
  induction xs with
  | nil => intro acc hsorted; exact hsorted
  | cons x rest ih =>
    intro acc hsorted
    simp only [List.foldl_cons]
    exact ih _ (insertNatUnique_strictlySorted x acc hsorted)

private theorem foldl_insertNatUnique_mem_iff :
    ∀ (xs acc : List Nat) (y : Nat),
      y ∈ xs.foldl (fun a x => insertNatUnique x a) acc ↔ y ∈ acc ∨ y ∈ xs := by
  intro xs
  induction xs with
  | nil => intro acc y; simp
  | cons x rest ih =>
    intro acc y
    simp only [List.foldl_cons, List.mem_cons]
    rw [ih (insertNatUnique x acc) y, mem_insertNatUnique_iff]
    constructor
    · rintro ((rfl | hacc) | hrest)
      · exact Or.inr (Or.inl rfl)
      · exact Or.inl hacc
      · exact Or.inr (Or.inr hrest)
    · rintro (hacc | rfl | hrest)
      · exact Or.inl (Or.inr hacc)
      · exact Or.inl (Or.inl rfl)
      · exact Or.inr hrest

private theorem strictlySortedNat_eq_of_mem_iff :
    ∀ (xs ys : List Nat), StrictlySortedNat xs → StrictlySortedNat ys →
      (∀ z, z ∈ xs ↔ z ∈ ys) → xs = ys
  | [], [], _, _, _ => rfl
  | [], y :: _, _, _, hmem => absurd ((hmem y).mpr List.mem_cons_self) (by simp)
  | x :: _, [], _, _, hmem => absurd ((hmem x).mp List.mem_cons_self) (by simp)
  | x :: xs, y :: ys, ⟨hxHead, hxsTail⟩, ⟨hyHead, hysTail⟩, hmem => by
    have hxy : x = y := by
      rcases List.mem_cons.mp ((hmem x).mp List.mem_cons_self) with rfl | hxTail
      · rfl
      · rcases List.mem_cons.mp ((hmem y).mpr List.mem_cons_self) with h | hyTail
        · exact h.symm
        · have h1 := hyHead x hxTail; have h2 := hxHead y hyTail; omega
    subst hxy
    have htailMem : ∀ z, z ∈ xs ↔ z ∈ ys := by
      intro z; have hz := hmem z; simp only [List.mem_cons] at hz
      constructor
      · intro hzx
        have hne : z ≠ x := fun heq => by subst heq; have := hxHead z hzx; omega
        exact (hz.mp (Or.inr hzx)).resolve_left hne
      · intro hzy
        have hne : z ≠ x := fun heq => by subst heq; have := hyHead z hzy; omega
        exact (hz.mpr (Or.inr hzy)).resolve_left hne
    rw [strictlySortedNat_eq_of_mem_iff xs ys hxsTail hysTail htailMem]

private theorem mem_canonicalNatList_iff (xs : List Nat) (y : Nat) :
    y ∈ canonicalNatList xs ↔ y ∈ xs := by
  unfold canonicalNatList
  rw [foldl_insertNatUnique_mem_iff]
  simp

/-! ## Private supporting lemmas: Artifact canonicalization -/

private theorem mem_insertArtifact_of_mem (item x : ArtifactSpec) (acc : List ArtifactSpec)
    (hx : x ∈ acc) :
    x ∈ insertArtifact item acc := by
  induction acc with
  | nil => cases hx
  | cons head tail ih =>
    unfold insertArtifact
    by_cases h1 : item.id < head.id
    · simp only [h1, ite_true]
      exact List.mem_cons_of_mem item hx
    · simp only [h1, ite_false]
      by_cases h2 : head.id < item.id
      · simp only [h2, ite_true]
        rcases List.mem_cons.mp hx with rfl | htail
        · exact List.mem_cons_self
        · exact List.mem_cons_of_mem head (ih htail)
      · simp only [h2, ite_false]
        exact hx

private theorem mem_insertArtifact_imp (item x : ArtifactSpec) (acc : List ArtifactSpec)
    (hx : x ∈ insertArtifact item acc) :
    x = item ∨ x ∈ acc := by
  induction acc with
  | nil =>
    simp [insertArtifact] at hx
    exact Or.inl hx
  | cons head tail ih =>
    unfold insertArtifact at hx
    by_cases h1 : item.id < head.id
    · simp only [h1, ite_true] at hx
      rcases List.mem_cons.mp hx with rfl | hrest
      · exact Or.inl rfl
      · exact Or.inr hrest
    · simp only [h1, ite_false] at hx
      by_cases h2 : head.id < item.id
      · simp only [h2, ite_true] at hx
        rcases List.mem_cons.mp hx with rfl | hrest
        · exact Or.inr List.mem_cons_self
        · rcases ih hrest with rfl | htail
          · exact Or.inl rfl
          · exact Or.inr (List.mem_cons_of_mem head htail)
      · simp only [h2, ite_false] at hx
        exact Or.inr hx

private theorem mem_insertArtifact_self (item : ArtifactSpec) (acc : List ArtifactSpec)
    (hcompat : ∀ y ∈ acc, y.id = item.id → y = item) :
    item ∈ insertArtifact item acc := by
  induction acc with
  | nil => simp [insertArtifact]
  | cons head tail ih =>
    unfold insertArtifact
    by_cases h1 : item.id < head.id
    · simp [h1]
    · simp only [h1, ite_false]
      by_cases h2 : head.id < item.id
      · simp only [h2, ite_true]
        apply List.mem_cons_of_mem
        exact ih (fun y hy => hcompat y (List.mem_cons_of_mem head hy))
      · simp only [h2, ite_false]
        have hid : head.id = item.id := by omega
        have heq : head = item := hcompat head List.mem_cons_self hid
        rw [heq]
        exact List.mem_cons_self

private theorem insertArtifact_strictlySorted (item : ArtifactSpec) :
    ∀ acc : List ArtifactSpec, StrictlySortedById acc →
      StrictlySortedById (insertArtifact item acc) := by
  intro acc
  induction acc with
  | nil =>
    intro _
    simp [insertArtifact, StrictlySortedById]
  | cons head tail ih =>
    intro hsorted
    rcases hsorted with ⟨hhead, htail⟩
    unfold insertArtifact
    by_cases h1 : item.id < head.id
    · simp only [h1, ite_true]
      unfold StrictlySortedById
      constructor
      · intro y hy
        rcases List.mem_cons.mp hy with rfl | hyTail
        · exact h1
        · exact Nat.lt_trans h1 (hhead y hyTail)
      · exact ⟨hhead, htail⟩
    · simp only [h1, ite_false]
      by_cases h2 : head.id < item.id
      · simp only [h2, ite_true]
        unfold StrictlySortedById
        constructor
        · intro y hy
          rcases mem_insertArtifact_imp item y tail hy with rfl | hyTail
          · exact h2
          · exact hhead y hyTail
        · exact ih htail
      · simp only [h2, ite_false]
        exact ⟨hhead, htail⟩

private theorem foldl_insertArtifact_strictlySorted :
    ∀ (xs acc : List ArtifactSpec), StrictlySortedById acc →
      StrictlySortedById (xs.foldl (fun a e => insertArtifact (canonicalArtifact e) a) acc) := by
  intro xs
  induction xs with
  | nil => intro acc hsorted; exact hsorted
  | cons x rest ih =>
    intro acc hsorted
    simp only [List.foldl_cons]
    exact ih _ (insertArtifact_strictlySorted (canonicalArtifact x) acc hsorted)

private theorem strictlySortedById_unique :
    ∀ xs : List ArtifactSpec, StrictlySortedById xs → ArtifactIdsUnique xs := by
  intro xs
  induction xs with
  | nil => intro _ a ha; cases ha
  | cons head tail ih =>
    intro hsorted a ha b hb hid
    rcases hsorted with ⟨hhead, htail⟩
    rcases List.mem_cons.mp ha with rfl | haTail
    · rcases List.mem_cons.mp hb with rfl | hbTail
      · rfl
      · have hlt := hhead b hbTail; omega
    · rcases List.mem_cons.mp hb with rfl | hbTail
      · have hlt := hhead a haTail; omega
      · exact ih htail a haTail b hbTail hid

private theorem strictlySortedById_eq_of_mem_iff :
    ∀ (xs ys : List ArtifactSpec),
      StrictlySortedById xs → StrictlySortedById ys →
      (∀ v, v ∈ xs ↔ v ∈ ys) → xs = ys
  | [], [], _, _, _ => rfl
  | [], y :: _, _, _, hmem => absurd ((hmem y).mpr List.mem_cons_self) (by simp)
  | x :: _, [], _, _, hmem => absurd ((hmem x).mp List.mem_cons_self) (by simp)
  | x :: xs, y :: ys, ⟨hxHead, hxsTail⟩, ⟨hyHead, hysTail⟩, hmem => by
    have hxy : x = y := by
      rcases List.mem_cons.mp ((hmem x).mp List.mem_cons_self) with rfl | hxTail
      · rfl
      · rcases List.mem_cons.mp ((hmem y).mpr List.mem_cons_self) with h | hyTail
        · exact h.symm
        · have h1 := hyHead x hxTail; have h2 := hxHead y hyTail; omega
    subst hxy
    have htailMem : ∀ z, z ∈ xs ↔ z ∈ ys := by
      intro z; have hz := hmem z; simp only [List.mem_cons] at hz
      constructor
      · intro hzx
        have hne : z ≠ x := fun heq => by subst heq; have := hxHead z hzx; omega
        exact (hz.mp (Or.inr hzx)).resolve_left hne
      · intro hzy
        have hne : z ≠ x := fun heq => by subst heq; have := hyHead z hzy; omega
        exact (hz.mpr (Or.inr hzy)).resolve_left hne
    rw [strictlySortedById_eq_of_mem_iff xs ys hxsTail hysTail htailMem]

private theorem foldl_insertArtifact_mem_imp :
    ∀ (xs acc : List ArtifactSpec) (v : ArtifactSpec),
      v ∈ xs.foldl (fun a e => insertArtifact (canonicalArtifact e) a) acc →
      v ∈ acc ∨ ∃ e ∈ xs, canonicalArtifact e = v := by
  intro xs
  induction xs with
  | nil =>
    intro acc v hv
    exact Or.inl hv
  | cons x rest ih =>
    intro acc v hv
    simp only [List.foldl_cons] at hv
    rcases ih (insertArtifact (canonicalArtifact x) acc) v hv with hvAcc' | ⟨e, he, rfl⟩
    · rcases mem_insertArtifact_imp (canonicalArtifact x) v acc hvAcc' with rfl | hvAcc
      · exact Or.inr ⟨x, List.mem_cons_self, rfl⟩
      · exact Or.inl hvAcc
    · exact Or.inr ⟨e, List.mem_cons_of_mem x he, rfl⟩

private theorem foldl_insertArtifact_mem_iff :
    ∀ (xs acc : List ArtifactSpec),
      (∀ y ∈ acc, ∀ e ∈ xs, y.id = e.id → y = canonicalArtifact e) →
      (∀ a ∈ xs, ∀ b ∈ xs, a.id = b.id → canonicalArtifact a = canonicalArtifact b) →
      ∀ v, v ∈ xs.foldl (fun a e => insertArtifact (canonicalArtifact e) a) acc ↔
        v ∈ acc ∨ ∃ e ∈ xs, canonicalArtifact e = v := by
  intro xs
  induction xs with
  | nil => intro acc _ _ v; simp
  | cons x rest ih =>
    intro acc hcompat hagree v
    simp only [List.foldl_cons]
    have hcompat' :
        ∀ y ∈ insertArtifact (canonicalArtifact x) acc,
          ∀ e ∈ rest, y.id = e.id → y = canonicalArtifact e := by
      intro y hy e he hid
      rcases mem_insertArtifact_imp (canonicalArtifact x) y acc hy with rfl | hyAcc
      · exact hagree x List.mem_cons_self e (List.mem_cons_of_mem x he) hid
      · exact hcompat y hyAcc e (List.mem_cons_of_mem x he) hid
    have hagree' :
        ∀ a ∈ rest, ∀ b ∈ rest, a.id = b.id → canonicalArtifact a = canonicalArtifact b := by
      intro a ha b hb
      exact hagree a (List.mem_cons_of_mem x ha) b (List.mem_cons_of_mem x hb)
    rw [ih (insertArtifact (canonicalArtifact x) acc) hcompat' hagree' v]
    constructor
    · intro h
      rcases h with hvAcc' | ⟨e, he, rfl⟩
      · rcases mem_insertArtifact_imp (canonicalArtifact x) v acc hvAcc' with rfl | hvAcc
        · exact Or.inr ⟨x, List.mem_cons_self, rfl⟩
        · exact Or.inl hvAcc
      · exact Or.inr ⟨e, List.mem_cons_of_mem x he, rfl⟩
    · intro h
      rcases h with hvAcc | ⟨e, he, rfl⟩
      · exact Or.inl (mem_insertArtifact_of_mem (canonicalArtifact x) v acc hvAcc)
      · rcases List.mem_cons.mp he with rfl | heRest
        · apply Or.inl
          apply mem_insertArtifact_self
          intro y hy hid
          exact hcompat y hy e List.mem_cons_self hid
        · exact Or.inr ⟨e, heRest, rfl⟩

private theorem agree_of_ids_nodup :
    ∀ xs : List ArtifactSpec, (xs.map (fun a => a.id)).Nodup →
      ∀ a ∈ xs, ∀ b ∈ xs, a.id = b.id → canonicalArtifact a = canonicalArtifact b := by
  intro xs
  induction xs with
  | nil => intro _ a ha; cases ha
  | cons head tail ih =>
    intro hnodup a ha b hb hid
    rw [List.map_cons, List.nodup_cons] at hnodup
    rcases hnodup with ⟨hnotMem, htailNodup⟩
    rcases List.mem_cons.mp ha with rfl | haTail
    · rcases List.mem_cons.mp hb with rfl | hbTail
      · rfl
      · exfalso
        apply hnotMem
        exact List.mem_map.mpr ⟨b, hbTail, hid.symm⟩
    · rcases List.mem_cons.mp hb with rfl | hbTail
      · exfalso
        apply hnotMem
        exact List.mem_map.mpr ⟨a, haTail, hid⟩
      · exact ih htailNodup a haTail b hbTail hid

/-! ## Private supporting lemmas: Diffing, comparison, and port gate -/

private theorem hasArtifactId_true_iff (id : Nat) (artifacts : List ArtifactSpec) :
    hasArtifactId id artifacts = true ↔ ∃ a ∈ artifacts, a.id = id := by
  induction artifacts with
  | nil => simp [hasArtifactId]
  | cons a rest ih =>
    unfold hasArtifactId
    by_cases h : a.id = id
    · simp [h]
    · simp [h, ih]

private theorem findArtifactById_spec (id : Nat) (artifacts : List ArtifactSpec)
    (a : ArtifactSpec) (h : findArtifactById id artifacts = some a) :
    a ∈ artifacts ∧ a.id = id := by
  induction artifacts with
  | nil => simp [findArtifactById] at h
  | cons head tail ih =>
    unfold findArtifactById at h
    by_cases hp : head.id = id
    · simp only [hp, ite_true, Option.some.injEq] at h
      subst h
      exact ⟨List.mem_cons_self, hp⟩
    · simp only [hp, ite_false] at h
      rcases ih h with ⟨hmem, hid⟩
      exact ⟨List.mem_cons_of_mem head hmem, hid⟩

private theorem isEmpty_false_of_mem {α : Type} {x : α} {xs : List α} (h : x ∈ xs) :
    xs.isEmpty = false := by
  cases xs with
  | nil => cases h
  | cons _ _ => rfl

private theorem mem_diffArtifacts_of_base {fromArts toArts : List ArtifactSpec} {d : FileDelta}
    (hne : fromArts ≠ toArts) (h : d ∈ artifactDiffBase fromArts toArts) :
    d ∈ diffArtifacts fromArts toArts := by
  unfold diffArtifacts
  simp only [hne, ite_false, isEmpty_false_of_mem h, Bool.false_eq_true]
  exact h

private theorem mem_diffRequiredFields_of_base {artifactId : Nat} {fromFields toFields : List Nat}
    {d : FileDelta} (hne : fromFields ≠ toFields)
    (h : d ∈ diffRequiredFieldsBase artifactId fromFields toFields) :
    d ∈ diffRequiredFields artifactId fromFields toFields := by
  unfold diffRequiredFields
  simp only [hne, ite_false, isEmpty_false_of_mem h, Bool.false_eq_true]
  exact h

private theorem diffArtifacts_ne_nil (fromArts toArts : List ArtifactSpec)
    (hne : fromArts ≠ toArts) :
    diffArtifacts fromArts toArts ≠ [] := by
  unfold diffArtifacts
  simp only [hne, ite_false]
  cases hb : (artifactDiffBase fromArts toArts).isEmpty with
  | true => simp
  | false =>
    simp only [Bool.false_eq_true, ite_false]
    intro hnil; rw [hnil] at hb; simp at hb

private theorem diffArtifacts_eq_nil_iff (fromArts toArts : List ArtifactSpec) :
    diffArtifacts fromArts toArts = [] ↔ fromArts = toArts := by
  by_cases h : fromArts = toArts
  · simp [diffArtifacts, h]
  · exact ⟨fun hnil => absurd hnil (diffArtifacts_ne_nil fromArts toArts h), fun heq => absurd heq h⟩

private theorem diffArtifact_mem_modelDiff (fromFp toFp : FileContractSpec)
    (fromArt toArt : ArtifactSpec) (delta : FileDelta)
    (hunique : ArtifactIdsUnique fromFp.artifacts)
    (hmem : fromArt ∈ fromFp.artifacts)
    (hfind : findArtifactById fromArt.id toFp.artifacts = some toArt)
    (hdelta : delta ∈ diffArtifact fromArt toArt)
    (hdiff : toArt ≠ fromArt) :
    delta ∈ modelDiffFileFingerprints fromFp toFp := by
  have hbaseMem : delta ∈ artifactDiffBase fromFp.artifacts toFp.artifacts := by
    unfold artifactDiffBase
    simp only [List.mem_append]
    exact Or.inr (List.mem_flatMap.mpr ⟨fromArt, hmem, by simp [hfind, hdelta]⟩)
  have hne : fromFp.artifacts ≠ toFp.artifacts := by
    intro heq
    rw [← heq] at hfind
    rcases findArtifactById_spec fromArt.id fromFp.artifacts toArt hfind with ⟨htoMem, htoId⟩
    exact hdiff (hunique toArt htoMem fromArt hmem htoId)
  exact mem_diffArtifacts_of_base hne hbaseMem

private theorem natAbsDiff_self (a : Nat) : natAbsDiff a a = 0 := by
  simp [natAbsDiff]

private theorem natAbsDiff_symm (a b : Nat) : natAbsDiff a b = natAbsDiff b a := by
  unfold natAbsDiff
  by_cases h1 : a ≤ b
  · by_cases h2 : b ≤ a
    · have : a = b := by omega
      subst this; simp
    · simp [h1, h2]
  · have h2 : b ≤ a := by omega
    simp [h1, h2]

private theorem withinTolerance_self (tol a : Nat) : withinTolerance tol a a = true := by
  simp [withinTolerance, natAbsDiff_self]

private theorem withinTolerance_symm (tol a b : Nat) :
    withinTolerance tol a b = withinTolerance tol b a := by
  simp [withinTolerance, natAbsDiff_symm]

private theorem compareCue_self (tol : Nat) (c : SubtitleCue) :
    compareCue tol c c = [] := by
  simp [compareCue, withinTolerance_self]

private theorem compareCue_symm (tol : Nat) (orig port : SubtitleCue) :
    compareCue tol orig port = compareCue tol port orig := by
  unfold compareCue
  rw [withinTolerance_symm tol orig.startMs port.startMs,
    withinTolerance_symm tol orig.endMs port.endMs]
  by_cases h : orig.textHash = port.textHash
  · simp [h]
  · have h' : port.textHash ≠ orig.textHash := fun heq => h heq.symm
    simp [h, h']

private theorem compareCue_tolerance_monotone (tol1 tol2 : Nat) (hle : tol1 ≤ tol2)
    (orig port : SubtitleCue) (h : compareCue tol1 orig port = []) :
    compareCue tol2 orig port = [] := by
  unfold compareCue at h ⊢
  rw [List.append_eq_nil_iff] at h ⊢
  rcases h with ⟨htime, htext⟩
  refine ⟨?_, htext⟩
  cases hw1 : withinTolerance tol1 orig.startMs port.startMs with
  | false => simp [hw1] at htime
  | true =>
    cases hw2 : withinTolerance tol1 orig.endMs port.endMs with
    | false => simp [hw1, hw2] at htime
    | true =>
      have hs : withinTolerance tol2 orig.startMs port.startMs = true := by
        simp only [withinTolerance, decide_eq_true_eq] at hw1 ⊢
        omega
      have he : withinTolerance tol2 orig.endMs port.endMs = true := by
        simp only [withinTolerance, decide_eq_true_eq] at hw2 ⊢
        omega
      simp [hs, he]

private theorem map_flipFileViolation_compareCue (tol : Nat) (orig port : SubtitleCue) :
    (compareCue tol orig port).map flipFileViolation = compareCue tol orig port := by
  unfold compareCue
  by_cases ht : (withinTolerance tol orig.startMs port.startMs &&
      withinTolerance tol orig.endMs port.endMs) = true <;>
    by_cases hx : orig.textHash = port.textHash <;>
    simp [ht, hx, flipFileViolation]

private theorem map_flipFileViolation_compareCueLists (tol : Nat) :
    ∀ (xs ys : List SubtitleCue),
      (compareCueLists tol xs ys).map flipFileViolation = compareCueLists tol xs ys := by
  intro xs
  induction xs with
  | nil =>
    intro ys
    cases ys <;> simp [compareCueLists, flipFileViolation]
  | cons o os ih =>
    intro ys
    cases ys with
    | nil => simp [compareCueLists, flipFileViolation]
    | cons p ps =>
      simp only [compareCueLists, List.map_append]
      rw [map_flipFileViolation_compareCue, ih ps]

private theorem decideGate_passed_iff (skewFailed evidenceFailed driftFailed : Bool) :
    (decideGate skewFailed evidenceFailed driftFailed).passed = true ↔
      skewFailed = false ∧ evidenceFailed = false ∧ driftFailed = false := by
  unfold decideGate decideFailure exitCodeFor
  cases skewFailed <;> cases evidenceFailed <;> cases driftFailed <;> simp

private theorem fileDeltasAllowed_zeroFlags (deltas : List FileDelta) :
    fileDeltasAllowed zeroFlags deltas = deltas.isEmpty := by
  cases deltas with
  | nil => rfl
  | cons delta rest =>
    rcases delta with ⟨deltaClass, target⟩
    cases deltaClass <;>
      simp [fileDeltasAllowed, fileDeltaAllowed, classifyDelta, zeroFlags]

private theorem fileViolationsAllowed_zeroFlags (violations : List FileViolationKind) :
    fileViolationsAllowed zeroFlags violations = violations.isEmpty := by
  cases violations with
  | nil => rfl
  | cons v rest =>
    cases v <;>
      simp [fileViolationsAllowed, fileViolationAllowed, zeroFlags]

private theorem fileEvidenceGap_eq_false_iff (evidence : Option FilePortEvidence) :
    fileEvidenceGap evidence = false ↔
      ∃ ev, evidence = some ev ∧
        (∀ element ∈ ev.required, element ∈ ev.covered) ∧
        ev.stale = [] := by
  cases evidence with
  | none => simp [fileEvidenceGap]
  | some ev => simp [fileEvidenceGap, fileUncovered, List.filter_eq_nil_iff]

/-! ## Public theorems: canonicalization and fingerprinting -/

/-- `canonicalNatList` always produces a strictly ascending list. -/
theorem canonicalNatList_sorted (xs : List Nat) :
    StrictlySortedNat (canonicalNatList xs) :=
  foldl_insertNatUnique_strictlySorted xs [] trivial

/-- Permutation invariance for `canonicalNatList`. -/
theorem canonicalNatList_perm_invariant {xs ys : List Nat} (hperm : List.Perm xs ys) :
    canonicalNatList xs = canonicalNatList ys := by
  apply strictlySortedNat_eq_of_mem_iff
  · exact canonicalNatList_sorted xs
  · exact canonicalNatList_sorted ys
  · intro z
    rw [mem_canonicalNatList_iff, mem_canonicalNatList_iff]
    exact hperm.mem_iff

/-- Idempotence for `canonicalNatList`. -/
theorem canonicalNatList_idempotent (xs : List Nat) :
    canonicalNatList (canonicalNatList xs) = canonicalNatList xs := by
  apply strictlySortedNat_eq_of_mem_iff
  · exact canonicalNatList_sorted (canonicalNatList xs)
  · exact canonicalNatList_sorted xs
  · intro z
    rw [mem_canonicalNatList_iff]

/-- Idempotence for `canonicalPolicy`. -/
theorem canonicalPolicy_idempotent (policy : NormalizePolicy) :
    canonicalPolicy (canonicalPolicy policy) = canonicalPolicy policy := by
  rcases policy with ⟨sk, nn, tw, sb, ip, tt⟩
  simp [canonicalPolicy, canonicalNatList_idempotent]

/-- Idempotence for `canonicalArtifact`. -/
theorem canonicalArtifact_idempotent (art : ArtifactSpec) :
    canonicalArtifact (canonicalArtifact art) = canonicalArtifact art := by
  rcases art with ⟨id, fmt, pol, hs, hg, rf⟩
  simp [canonicalArtifact, canonicalPolicy_idempotent, canonicalNatList_idempotent]

/-- Canonical file-contract fingerprints always have strictly sorted artifact IDs. -/
theorem file_fingerprint_artifacts_sorted (spec : FileContractSpec) :
    StrictlySortedById (modelFileFingerprint spec).artifacts :=
  foldl_insertArtifact_strictlySorted spec.artifacts [] trivial

/-- Canonical file-contract fingerprints always have unique artifact IDs. -/
theorem file_fingerprint_artifacts_unique (spec : FileContractSpec) :
    ArtifactIdsUnique (modelFileFingerprint spec).artifacts :=
  strictlySortedById_unique _ (file_fingerprint_artifacts_sorted spec)

/-- Determinism: the same file-contract spec always yields the same fingerprint. -/
theorem file_fingerprint_deterministic (spec : FileContractSpec) :
    modelFileFingerprint spec = modelFileFingerprint spec :=
  rfl

/-- Idempotence: fingerprinting an already-fingerprinted spec is a no-op. -/
theorem file_fingerprint_idempotent (spec : FileContractSpec) :
    modelFileFingerprint (modelFileFingerprint spec) = modelFileFingerprint spec := by
  unfold modelFileFingerprint
  simp only [FileContractSpec.mk.injEq, true_and]
  have hsorted : StrictlySortedById (canonicalArtifacts spec.artifacts) :=
    foldl_insertArtifact_strictlySorted spec.artifacts [] trivial
  have hunique : ArtifactIdsUnique (canonicalArtifacts spec.artifacts) :=
    strictlySortedById_unique _ hsorted
  have hallCanon : ∀ a ∈ canonicalArtifacts spec.artifacts, canonicalArtifact a = a := by
    intro a ha
    rcases foldl_insertArtifact_mem_imp spec.artifacts [] a ha with hnil | ⟨e, _, rfl⟩
    · cases hnil
    · exact canonicalArtifact_idempotent e
  have hagree :
      ∀ a ∈ canonicalArtifacts spec.artifacts, ∀ b ∈ canonicalArtifacts spec.artifacts,
        a.id = b.id → canonicalArtifact a = canonicalArtifact b := by
    intro a ha b hb hid
    rw [hallCanon a ha, hallCanon b hb]
    exact hunique a ha b hb hid
  apply strictlySortedById_eq_of_mem_iff
  · exact foldl_insertArtifact_strictlySorted (canonicalArtifacts spec.artifacts) [] trivial
  · exact hsorted
  · intro v
    change v ∈ (canonicalArtifacts spec.artifacts).foldl
      (fun a e => insertArtifact (canonicalArtifact e) a) [] ↔
      v ∈ canonicalArtifacts spec.artifacts
    rw [foldl_insertArtifact_mem_iff (canonicalArtifacts spec.artifacts) [] (by simp) hagree v]
    simp only [List.not_mem_nil, false_or]
    constructor
    · rintro ⟨e, he, rfl⟩
      rw [hallCanon e he]
      exact he
    · intro hv
      exact ⟨v, hv, hallCanon v hv⟩

/-- Permutation invariance: permuting a duplicate-free artifact list with equal
contract version leaves `modelFileFingerprint` unchanged. -/
theorem file_fingerprint_perm_invariant (fromSpec toSpec : FileContractSpec)
    (hartifacts : List.Perm fromSpec.artifacts toSpec.artifacts)
    (hnodup : (fromSpec.artifacts.map (fun a => a.id)).Nodup)
    (hver : fromSpec.version = toSpec.version) :
    modelFileFingerprint fromSpec = modelFileFingerprint toSpec := by
  unfold modelFileFingerprint
  have hagreeFrom :
      ∀ a ∈ fromSpec.artifacts, ∀ b ∈ fromSpec.artifacts,
        a.id = b.id → canonicalArtifact a = canonicalArtifact b :=
    agree_of_ids_nodup fromSpec.artifacts hnodup
  have hagreeTo :
      ∀ a ∈ toSpec.artifacts, ∀ b ∈ toSpec.artifacts,
        a.id = b.id → canonicalArtifact a = canonicalArtifact b := by
    intro a ha b hb
    exact hagreeFrom a (hartifacts.mem_iff.mpr ha) b (hartifacts.mem_iff.mpr hb)
  have hcanonEq : canonicalArtifacts fromSpec.artifacts = canonicalArtifacts toSpec.artifacts := by
    apply strictlySortedById_eq_of_mem_iff
    · exact foldl_insertArtifact_strictlySorted fromSpec.artifacts [] trivial
    · exact foldl_insertArtifact_strictlySorted toSpec.artifacts [] trivial
    · intro v
      unfold canonicalArtifacts
      rw [foldl_insertArtifact_mem_iff fromSpec.artifacts [] (by simp) hagreeFrom v]
      rw [foldl_insertArtifact_mem_iff toSpec.artifacts [] (by simp) hagreeTo v]
      simp only [List.not_mem_nil, false_or]
      constructor
      · rintro ⟨e, he, rfl⟩
        exact ⟨e, hartifacts.mem_iff.mp he, rfl⟩
      · rintro ⟨e, he, rfl⟩
        exact ⟨e, hartifacts.mem_iff.mpr he, rfl⟩
  rw [hver, hcanonEq]

/-! ## Public theorems: diff reflexivity and soundness -/

/-- Diff reflexivity: diffing any fingerprint against itself produces no deltas. -/
theorem file_diff_refl (fp : FileContractSpec) :
    modelDiffFileFingerprints fp fp = [] := by
  simp [modelDiffFileFingerprints, diffArtifacts]

/-- Diff soundness: the structural diff is empty iff the artifact lists are equal. -/
theorem file_diff_nil_iff_artifacts_eq (fromFp toFp : FileContractSpec) :
    modelDiffFileFingerprints fromFp toFp = [] ↔ fromFp.artifacts = toFp.artifacts :=
  diffArtifacts_eq_nil_iff fromFp.artifacts toFp.artifacts

/-- When versions agree, structural diff is empty iff the two fingerprints are equal. -/
theorem file_diff_nil_iff_eq (fromFp toFp : FileContractSpec)
    (hver : fromFp.version = toFp.version) :
    modelDiffFileFingerprints fromFp toFp = [] ↔ fromFp = toFp := by
  rw [file_diff_nil_iff_artifacts_eq]
  rcases fromFp with ⟨v1, a1⟩
  rcases toFp with ⟨v2, a2⟩
  simp only [FileContractSpec.mk.injEq] at hver ⊢
  simp [hver]

/-- A dropped artifact surfaces as a `.missing` delta targeting `.artifact a.id`. -/
theorem file_missing_artifact_detected (fromFp toFp : FileContractSpec) (a : ArtifactSpec)
    (hmem : a ∈ fromFp.artifacts)
    (habsent : hasArtifactId a.id toFp.artifacts = false) :
    { deltaClass := .missing, target := .artifact a.id } ∈
      modelDiffFileFingerprints fromFp toFp := by
  have hne : fromFp.artifacts ≠ toFp.artifacts := by
    intro heq
    have htrue := (hasArtifactId_true_iff a.id toFp.artifacts).mpr ⟨a, heq ▸ hmem, rfl⟩
    rw [habsent] at htrue; cases htrue
  apply mem_diffArtifacts_of_base hne
  unfold artifactDiffBase
  simp only [List.mem_append]
  exact Or.inl (Or.inl (List.mem_map.mpr ⟨a, List.mem_filter.mpr ⟨hmem, by simp [habsent]⟩, rfl⟩))

/-- A newly added artifact surfaces as an `.added` delta targeting `.artifact a.id`. -/
theorem file_added_artifact_detected (fromFp toFp : FileContractSpec) (a : ArtifactSpec)
    (hmem : a ∈ toFp.artifacts)
    (habsent : hasArtifactId a.id fromFp.artifacts = false) :
    { deltaClass := .added, target := .artifact a.id } ∈
      modelDiffFileFingerprints fromFp toFp := by
  have hne : fromFp.artifacts ≠ toFp.artifacts := by
    intro heq
    have htrue := (hasArtifactId_true_iff a.id fromFp.artifacts).mpr ⟨a, heq.symm ▸ hmem, rfl⟩
    rw [habsent] at htrue; cases htrue
  apply mem_diffArtifacts_of_base hne
  unfold artifactDiffBase
  simp only [List.mem_append]
  exact Or.inl (Or.inr (List.mem_map.mpr ⟨a, List.mem_filter.mpr ⟨hmem, by simp [habsent]⟩, rfl⟩))

/-- Changing an artifact's `format` surfaces as a `.changed` `.format` delta. -/
theorem file_format_change_detected (fromFp toFp : FileContractSpec)
    (fromArt toArt : ArtifactSpec)
    (hunique : ArtifactIdsUnique fromFp.artifacts)
    (hmem : fromArt ∈ fromFp.artifacts)
    (hfind : findArtifactById fromArt.id toFp.artifacts = some toArt)
    (hfmt : fromArt.format ≠ toArt.format) :
    { deltaClass := .changed, target := .format fromArt.id } ∈
      modelDiffFileFingerprints fromFp toFp := by
  apply diffArtifact_mem_modelDiff fromFp toFp fromArt toArt _ hunique hmem hfind
  · unfold diffArtifact
    simp [hfmt]
  · intro heq; apply hfmt; rw [heq]

/-- Changing an artifact's `policy` surfaces as a `.changed` `.normalizePolicy` delta. -/
theorem file_policy_change_detected (fromFp toFp : FileContractSpec)
    (fromArt toArt : ArtifactSpec)
    (hunique : ArtifactIdsUnique fromFp.artifacts)
    (hmem : fromArt ∈ fromFp.artifacts)
    (hfind : findArtifactById fromArt.id toFp.artifacts = some toArt)
    (hpol : fromArt.policy ≠ toArt.policy) :
    { deltaClass := .changed, target := .normalizePolicy fromArt.id } ∈
      modelDiffFileFingerprints fromFp toFp := by
  apply diffArtifact_mem_modelDiff fromFp toFp fromArt toArt _ hunique hmem hfind
  · unfold diffArtifact
    simp [hpol]
  · intro heq; apply hpol; rw [heq]

/-- Toggling an artifact's `hasSchema` surfaces as a `.schema` delta. -/
theorem file_schema_change_detected (fromFp toFp : FileContractSpec)
    (fromArt toArt : ArtifactSpec)
    (hunique : ArtifactIdsUnique fromFp.artifacts)
    (hmem : fromArt ∈ fromFp.artifacts)
    (hfind : findArtifactById fromArt.id toFp.artifacts = some toArt)
    (hsch : fromArt.hasSchema ≠ toArt.hasSchema) :
    { deltaClass := if toArt.hasSchema then .added else .missing,
      target := .schema fromArt.id } ∈
      modelDiffFileFingerprints fromFp toFp := by
  apply diffArtifact_mem_modelDiff fromFp toFp fromArt toArt _ hunique hmem hfind
  · unfold diffArtifact diffPresenceFlag
    cases hfrom : fromArt.hasSchema <;> cases hto : toArt.hasSchema <;> simp_all
  · intro heq; apply hsch; rw [heq]

/-- Toggling an artifact's `hasGolden` surfaces as a `.golden` delta. -/
theorem file_golden_change_detected (fromFp toFp : FileContractSpec)
    (fromArt toArt : ArtifactSpec)
    (hunique : ArtifactIdsUnique fromFp.artifacts)
    (hmem : fromArt ∈ fromFp.artifacts)
    (hfind : findArtifactById fromArt.id toFp.artifacts = some toArt)
    (hgold : fromArt.hasGolden ≠ toArt.hasGolden) :
    { deltaClass := if toArt.hasGolden then .added else .missing,
      target := .golden fromArt.id } ∈
      modelDiffFileFingerprints fromFp toFp := by
  apply diffArtifact_mem_modelDiff fromFp toFp fromArt toArt _ hunique hmem hfind
  · unfold diffArtifact diffPresenceFlag
    cases hfrom : fromArt.hasGolden <;> cases hto : toArt.hasGolden <;> simp_all
  · intro heq; apply hgold; rw [heq]

/-- Dropping a required field surfaces as a `.missing` `.requiredField` delta. -/
theorem file_required_field_missing_detected (fromFp toFp : FileContractSpec)
    (fromArt toArt : ArtifactSpec) (fieldId : Nat)
    (hunique : ArtifactIdsUnique fromFp.artifacts)
    (hmem : fromArt ∈ fromFp.artifacts)
    (hfind : findArtifactById fromArt.id toFp.artifacts = some toArt)
    (hfield : fieldId ∈ fromArt.requiredFields)
    (habsent : fieldId ∉ toArt.requiredFields) :
    { deltaClass := .missing, target := .requiredField fromArt.id fieldId } ∈
      modelDiffFileFingerprints fromFp toFp := by
  have hneFields : fromArt.requiredFields ≠ toArt.requiredFields :=
    fun heq => habsent (heq ▸ hfield)
  have hbaseMem : { deltaClass := .missing, target := .requiredField fromArt.id fieldId } ∈
      diffRequiredFieldsBase fromArt.id fromArt.requiredFields toArt.requiredFields := by
    unfold diffRequiredFieldsBase
    simp only [List.mem_append]
    exact Or.inl (List.mem_map.mpr ⟨fieldId, List.mem_filter.mpr ⟨hfield, by simp [habsent]⟩, rfl⟩)
  apply diffArtifact_mem_modelDiff fromFp toFp fromArt toArt _ hunique hmem hfind
  · unfold diffArtifact
    simp only [List.mem_append]
    exact Or.inr (mem_diffRequiredFields_of_base hneFields hbaseMem)
  · intro heq; apply hneFields; rw [heq]

/-- Adding a required field surfaces as an `.added` `.requiredField` delta. -/
theorem file_required_field_added_detected (fromFp toFp : FileContractSpec)
    (fromArt toArt : ArtifactSpec) (fieldId : Nat)
    (hunique : ArtifactIdsUnique fromFp.artifacts)
    (hmem : fromArt ∈ fromFp.artifacts)
    (hfind : findArtifactById fromArt.id toFp.artifacts = some toArt)
    (hfield : fieldId ∈ toArt.requiredFields)
    (habsent : fieldId ∉ fromArt.requiredFields) :
    { deltaClass := .added, target := .requiredField fromArt.id fieldId } ∈
      modelDiffFileFingerprints fromFp toFp := by
  have hneFields : fromArt.requiredFields ≠ toArt.requiredFields :=
    fun heq => habsent (heq.symm ▸ hfield)
  have hbaseMem : { deltaClass := .added, target := .requiredField fromArt.id fieldId } ∈
      diffRequiredFieldsBase fromArt.id fromArt.requiredFields toArt.requiredFields := by
    unfold diffRequiredFieldsBase
    simp only [List.mem_append]
    exact Or.inr (List.mem_map.mpr ⟨fieldId, List.mem_filter.mpr ⟨hfield, by simp [habsent]⟩, rfl⟩)
  apply diffArtifact_mem_modelDiff fromFp toFp fromArt toArt _ hunique hmem hfind
  · unfold diffArtifact
    simp only [List.mem_append]
    exact Or.inr (mem_diffRequiredFields_of_base hneFields hbaseMem)
  · intro heq; apply hneFields; rw [heq]

/-! ## Public theorems: artifact comparison reflexivity and symmetry -/

/-- Comparing any subtitle cue list against itself yields no violations. -/
theorem compare_cue_lists_refl (tol : Nat) (cues : List SubtitleCue) :
    compareCueLists tol cues cues = [] := by
  induction cues with
  | nil => rfl
  | cons c rest ih =>
    simp [compareCueLists, compareCue_self, ih]

/-- Subtitle cue list comparison is symmetric. -/
theorem compare_cue_lists_symm (tol : Nat) :
    ∀ (orig port : List SubtitleCue),
      compareCueLists tol orig port = compareCueLists tol port orig := by
  intro orig
  induction orig with
  | nil =>
    intro port
    cases port <;> rfl
  | cons o os ih =>
    intro port
    cases port with
    | nil => rfl
    | cons p ps =>
      simp only [compareCueLists]
      rw [compareCue_symm, ih ps]

/-- Widening `timestampToleranceMs` preserves passing cue list comparisons. -/
theorem compare_cue_lists_tolerance_monotone (tol1 tol2 : Nat) (hle : tol1 ≤ tol2) :
    ∀ (orig port : List SubtitleCue),
      compareCueLists tol1 orig port = [] →
      compareCueLists tol2 orig port = [] := by
  intro orig
  induction orig with
  | nil =>
    intro port h
    cases port with
    | nil => rfl
    | cons _ _ => simp [compareCueLists] at h
  | cons o os ih =>
    intro port h
    cases port with
    | nil => simp [compareCueLists] at h
    | cons p ps =>
      simp only [compareCueLists, List.append_eq_nil_iff] at h ⊢
      exact ⟨compareCue_tolerance_monotone tol1 tol2 hle o p h.1, ih ps h.2⟩

/-- Artifact status comparison reflexivity: comparing any absent or well-formed
(`parseOk = true ∧ schemaOk = true`) artifact status against itself produces no
violations. -/
theorem compare_artifact_status_refl (policy : NormalizePolicy) (s : ArtifactStatus)
    (hwf : s.present = false ∨ (s.parseOk = true ∧ s.schemaOk = true)) :
    modelCompareArtifactStatus policy s s = [] := by
  unfold modelCompareArtifactStatus
  rcases hwf with habs | ⟨hparse, hschema⟩
  · simp [habs]
  · cases hp : s.present with
    | false => rfl
    | true =>
      cases hc : s.cues with
      | none => simp [hparse, hschema]
      | some cs => simp [hparse, hschema, compare_cue_lists_refl]

/-- Violation-level symmetry: swapping `orig` and `port` produces the exact
flipped violation list (`missingFile ↔ extraFile`, all other kinds fixed). -/
theorem compare_artifact_status_violations_symm (policy : NormalizePolicy)
    (orig port : ArtifactStatus) :
    (modelCompareArtifactStatus policy orig port).map flipFileViolation =
      modelCompareArtifactStatus policy port orig := by
  unfold modelCompareArtifactStatus
  cases hop : orig.present <;> cases hpp : port.present
  · rfl
  · rfl
  · rfl
  · simp only [List.map_append]
    have hparseComm : (orig.parseOk && port.parseOk) = (port.parseOk && orig.parseOk) :=
      Bool.and_comm _ _
    have hschemaComm : (orig.schemaOk && port.schemaOk) = (port.schemaOk && orig.schemaOk) :=
      Bool.and_comm _ _
    rw [hparseComm, hschemaComm]
    have hvParse :
        (if (port.parseOk && orig.parseOk) = true then [] else [FileViolationKind.parseError]).map
          flipFileViolation =
        (if (port.parseOk && orig.parseOk) = true then [] else [FileViolationKind.parseError]) := by
      cases (port.parseOk && orig.parseOk) <;> rfl
    have hvSchema :
        (if (port.schemaOk && orig.schemaOk) = true then [] else [FileViolationKind.schemaViolation]).map
          flipFileViolation =
        (if (port.schemaOk && orig.schemaOk) = true then [] else [FileViolationKind.schemaViolation]) := by
      cases (port.schemaOk && orig.schemaOk) <;> rfl
    rw [hvParse, hvSchema]
    congr 1
    cases hok : (port.parseOk && orig.parseOk) with
    | false => rfl
    | true =>
      simp only [ite_true]
      cases hoc : orig.cues <;> cases hpc : port.cues
      · by_cases hh : orig.contentHash = port.contentHash
        · simp [hh]
        · have hh' : port.contentHash ≠ orig.contentHash := fun heq => hh heq.symm
          simp [hh, hh', flipFileViolation]
      · rfl
      · rfl
      · rename_i oc pc
        rw [map_flipFileViolation_compareCueLists, compare_cue_lists_symm]

/-- Match symmetry: `modelCompareArtifactStatus` agrees on match/mismatch
regardless of argument order. -/
theorem compare_artifact_status_match_symm (policy : NormalizePolicy)
    (orig port : ArtifactStatus) :
    (modelCompareArtifactStatus policy orig port).isEmpty =
      (modelCompareArtifactStatus policy port orig).isEmpty := by
  rw [← compare_artifact_status_violations_symm policy orig port]
  cases modelCompareArtifactStatus policy orig port <;> rfl

/-- Nil-equivalence symmetry: `orig` matches `port` iff `port` matches `orig`. -/
theorem compare_artifact_status_nil_iff_symm (policy : NormalizePolicy)
    (orig port : ArtifactStatus) :
    modelCompareArtifactStatus policy orig port = [] ↔
      modelCompareArtifactStatus policy port orig = [] := by
  rw [← compare_artifact_status_violations_symm policy orig port]
  simp

/-! ## Public theorems: port-gate precedence and soundness -/

/-- Priority 1: version skew always takes precedence over evidence gaps and
structural/golden/schema drift, returning `.fingerprintSkew` and exit code `5`. -/
theorem file_port_gate_skew_priority (flags : Flags)
    (fromFp toFp : FileContractSpec) (evidence : Option FilePortEvidence)
    (violations : List FileViolationKind)
    (hskew : skewFails flags fromFp.version toFp.version = true) :
    modelFilePortGate flags fromFp toFp evidence violations =
      { failureClass := some .fingerprintSkew, exitCode := 5, passed := false } := by
  unfold modelFilePortGate
  dsimp only
  rw [hskew]
  simp [decideGate, decideFailure, exitCodeFor]

/-- Priority 2: when version skew does not fail, an evidence gap takes
precedence over structural/golden/schema drift, returning `.missingEvidence`
and exit code `4`. -/
theorem file_port_gate_evidence_priority (flags : Flags)
    (fromFp toFp : FileContractSpec) (evidence : Option FilePortEvidence)
    (violations : List FileViolationKind)
    (hnoSkew : skewFails flags fromFp.version toFp.version = false)
    (hev : evidenceMissingFails (fileEvidenceGap evidence) flags.skipEvidence = true) :
    modelFilePortGate flags fromFp toFp evidence violations =
      { failureClass := some .missingEvidence, exitCode := 4, passed := false } := by
  unfold modelFilePortGate
  dsimp only
  rw [hnoSkew, hev]
  simp [decideGate, decideFailure, exitCodeFor]

/-- Priority 3: when version skew and evidence pass, any disallowed structural,
golden, or schema drift returns `.structuralDrift` and exit code `3`. -/
theorem file_port_gate_drift_priority (flags : Flags)
    (fromFp toFp : FileContractSpec) (evidence : Option FilePortEvidence)
    (violations : List FileViolationKind)
    (hnoSkew : skewFails flags fromFp.version toFp.version = false)
    (hnoEv : evidenceMissingFails (fileEvidenceGap evidence) flags.skipEvidence = false)
    (hdrift : fileDriftFails flags fromFp toFp violations = true) :
    modelFilePortGate flags fromFp toFp evidence violations =
      { failureClass := some .structuralDrift, exitCode := 3, passed := false } := by
  unfold modelFilePortGate
  dsimp only
  rw [hnoSkew, hnoEv, hdrift]
  simp [decideGate, decideFailure, exitCodeFor]

/-- Priority 4 (pass): when skew, evidence, and drift all pass, the gate
returns `failureClass = none`, `exitCode = 0`, and `passed = true`. -/
theorem file_port_gate_pass_exit_zero (flags : Flags)
    (fromFp toFp : FileContractSpec) (evidence : Option FilePortEvidence)
    (violations : List FileViolationKind)
    (hnoSkew : skewFails flags fromFp.version toFp.version = false)
    (hnoEv : evidenceMissingFails (fileEvidenceGap evidence) flags.skipEvidence = false)
    (hnoDrift : fileDriftFails flags fromFp toFp violations = false) :
    modelFilePortGate flags fromFp toFp evidence violations =
      { failureClass := none, exitCode := 0, passed := true } := by
  unfold modelFilePortGate
  dsimp only
  rw [hnoSkew, hnoEv, hnoDrift]
  simp [decideGate, decideFailure, exitCodeFor]

/-- Headline soundness: with zero relaxation flags, the file port gate passes
iff versions equal, fingerprints equal, no artifact violations occurred, and
evidence is present with every required element covered and no stale entries. -/
theorem file_port_gate_zero_flag_pass_iff (fromFp toFp : FileContractSpec)
    (evidence : Option FilePortEvidence) (violations : List FileViolationKind) :
    (modelFilePortGate zeroFlags fromFp toFp evidence violations).passed = true ↔
      fromFp = toFp ∧
      violations = [] ∧
      ∃ ev, evidence = some ev ∧
        (∀ element ∈ ev.required, element ∈ ev.covered) ∧
        ev.stale = [] := by
  have hskewEq : skewFails zeroFlags fromFp.version toFp.version = false ↔
      fromFp.version = toFp.version := by
    unfold skewFails skewAccepted
    simp [zeroFlags]
  have hevEq : evidenceMissingFails (fileEvidenceGap evidence) zeroFlags.skipEvidence = false ↔
      fileEvidenceGap evidence = false := by
    simp [evidenceMissingFails, zeroFlags]
  have hdriftEq : fileDriftFails zeroFlags fromFp toFp violations = false ↔
      modelDiffFileFingerprints fromFp toFp = [] ∧ violations = [] := by
    unfold fileDriftFails
    rw [fileDeltasAllowed_zeroFlags, fileViolationsAllowed_zeroFlags]
    cases hd : modelDiffFileFingerprints fromFp toFp <;> cases hv : violations <;> simp
  unfold modelFilePortGate
  rw [decideGate_passed_iff, hskewEq, hevEq, fileEvidenceGap_eq_false_iff, hdriftEq]
  constructor
  · rintro ⟨hver, hev, hdiff, hviol⟩
    exact ⟨(file_diff_nil_iff_eq fromFp toFp hver).mp hdiff, hviol, hev⟩
  · rintro ⟨heq, hviol, hev⟩
    have hver : fromFp.version = toFp.version := by rw [heq]
    exact ⟨hver, hev, (file_diff_nil_iff_eq fromFp toFp hver).mpr heq, hviol⟩

/-- Missing evidence fails the file port gate whenever `--skip-evidence` is false. -/
theorem file_port_gate_missing_evidence_fails (flags : Flags)
    (fromFp toFp : FileContractSpec) (violations : List FileViolationKind)
    (hskip : flags.skipEvidence = false) :
    (modelFilePortGate flags fromFp toFp none violations).passed = false := by
  cases h : (modelFilePortGate flags fromFp toFp none violations).passed with
  | false => rfl
  | true =>
    unfold modelFilePortGate at h
    have hev := (decideGate_passed_iff _ _ _).mp h |>.2.1
    simp [evidenceMissingFails, fileEvidenceGap, hskip] at hev

/-- Parse, schema, content, and subtitle cue violations are never allowed by
relaxation flags. -/
theorem file_content_or_schema_violation_never_allowed (flags : Flags)
    (v : FileViolationKind)
    (hkind : v = .parseError ∨ v = .schemaViolation ∨ v = .contentDrift ∨
      v = .cueCountMismatch ∨ v = .cueTimestampDrift ∨ v = .cueTextDrift) :
    fileViolationAllowed flags v = false := by
  rcases hkind with rfl | rfl | rfl | rfl | rfl | rfl <;> rfl

/-- Conservation: every file delta is classified as added, missing, or changed
exactly once. -/
theorem file_delta_count_conservation (deltas : List FileDelta) :
    deltas.length =
      countFileClass .added deltas + countFileClass .missing deltas +
        countFileClass .changed deltas := by
  induction deltas with
  | nil => rfl
  | cons delta rest ih =>
    rcases delta with ⟨deltaClass, target⟩
    cases deltaClass <;> simp [countFileClass] at ih ⊢ <;> omega

end Nasca.FileContract
