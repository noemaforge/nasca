/-!
# Lock: when a contract still matches its lockfile

Models `src/core/lock.rs` (issue #146). `nasca lock` pins the contract, its
evidence sidecar and the fingerprint version; `nasca verify` and `nasca check`
compare the working files with that pin. Digests, versions and commits are
opaque `Nat`s; hashing, parsing the lockfile and reading files stay in Rust.

The contract digest is of the file's bytes. The evidence digest is of the
sidecar without its `provenance` object: assembling writes the time, the commit
and the Nasca version there, so with it an unchanged contract would drift each
time it is assembled. An edit to `provenance` alone is therefore not drift.
A contract that cannot be read, and a sidecar that cannot be read or is not
strict JSON, count as files that do not exist.
-/

namespace Nasca.Lock

/-- What a lockfile records. -/
structure Lock where
  spec : Nat
  evidence : Nat
  fingerprintVersion : Nat
  /-- Provenance. Recorded for people, never compared. -/
  commit : Option Nat
  /-- Provenance. Recorded for people, never compared. -/
  nascaVersion : Nat
  deriving DecidableEq, Repr

/-- The files being checked, and the fingerprint version of the running
Nasca. `none` is a file that does not exist or cannot be read. -/
structure Working where
  spec : Option Nat
  evidence : Option Nat
  fingerprintVersion : Nat
  deriving DecidableEq, Repr

/-- The lockfile as found on disk. -/
inductive LockFile
  | absent
  /-- Present but unreadable, malformed, or of an unknown format version. -/
  | invalid
  | present (lock : Lock)
  deriving DecidableEq, Repr

inductive Drift
  | fingerprintVersion
  | evidence
  | spec
  deriving DecidableEq, Repr

inductive Outcome
  /-- There is no lockfile, and none was demanded. -/
  | notLocked
  | matched
  /-- There is no lockfile, and `--locked` demanded one. -/
  | missingLock
  | invalidLock
  | drifted (first : Drift) (rest : List Drift)
  deriving DecidableEq, Repr

/-- Write a lock over the working files; `none` when one does not exist. -/
def writeLock (working : Working) (commit : Option Nat) (nascaVersion : Nat) : Option Lock :=
  match working.spec, working.evidence with
  | some spec, some evidence =>
    some ⟨spec, evidence, working.fingerprintVersion, commit, nascaVersion⟩
  | _, _ => none

/-- Everything that differs, in order of failure priority. -/
def drifts (lock : Lock) (working : Working) : List Drift :=
  (if working.fingerprintVersion == lock.fingerprintVersion then [] else [.fingerprintVersion]) ++
  (if working.evidence == some lock.evidence then [] else [.evidence]) ++
  (if working.spec == some lock.spec then [] else [.spec])

/-- Compare the working files with the lockfile. `required` is `--locked`. -/
def checkLock (required : Bool) (file : LockFile) (working : Working) : Outcome :=
  match file with
  | .absent => if required then .missingLock else .notLocked
  | .invalid => .invalidLock
  | .present lock =>
    match drifts lock working with
    | [] => .matched
    | first :: rest => .drifted first rest

/-- Exit codes: 3 for the contract, 4 for its evidence and 5 for the
fingerprint version, as in the port gate, and the general error code when the
lockfile itself is the problem. -/
def exitCode : Outcome → Nat
  | .notLocked => 0
  | .matched => 0
  | .missingLock => 1
  | .invalidLock => 1
  | .drifted .spec _ => 3
  | .drifted .evidence _ => 4
  | .drifted .fingerprintVersion _ => 5

/-- The exit code of a command that has its own result and a lock result. The
lock's comes first, so that a drift keeps its code when the command fails too. -/
def combinedExit (own : Nat) (outcome : Outcome) : Nat :=
  if exitCode outcome == 0 then own else exitCode outcome

/-! ## What a pass means -/

theorem drifts_eq_nil_iff (lock : Lock) (working : Working) :
    drifts lock working = [] ↔
      working.spec = some lock.spec ∧ working.evidence = some lock.evidence ∧
        working.fingerprintVersion = lock.fingerprintVersion := by
  unfold drifts
  by_cases hf : working.fingerprintVersion = lock.fingerprintVersion <;>
    by_cases he : working.evidence = some lock.evidence <;>
      by_cases hs : working.spec = some lock.spec <;> simp [hf, he, hs]

/-- A locked contract matches exactly when both files and the fingerprint
version are the pinned ones. -/
theorem matched_iff (required : Bool) (lock : Lock) (working : Working) :
    checkLock required (.present lock) working = .matched ↔
      working.spec = some lock.spec ∧ working.evidence = some lock.evidence ∧
        working.fingerprintVersion = lock.fingerprintVersion := by
  rw [← drifts_eq_nil_iff]
  cases h : drifts lock working <;> simp [checkLock, h]

/-- The only ways to exit zero: a match, or no lockfile and no demand for
one. -/
theorem exit_zero_iff (required : Bool) (file : LockFile) (working : Working) :
    exitCode (checkLock required file working) = 0 ↔
      (∃ lock, file = .present lock ∧ drifts lock working = []) ∨
        (file = .absent ∧ required = false) := by
  cases file with
  | absent => cases required <;> simp [checkLock, exitCode]
  | invalid => simp [checkLock, exitCode]
  | present lock =>
    cases h : drifts lock working with
    | nil => simp [checkLock, exitCode, h]
    | cons first rest => cases first <;> simp [checkLock, exitCode, h]

/-- With `--locked`, exit zero means that the files are the pinned ones. -/
theorem locked_pass_is_pinned {file : LockFile} {working : Working}
    (h : exitCode (checkLock true file working) = 0) :
    ∃ lock, file = .present lock ∧ working.spec = some lock.spec ∧
      working.evidence = some lock.evidence ∧
        working.fingerprintVersion = lock.fingerprintVersion := by
  rcases (exit_zero_iff true file working).mp h with ⟨lock, hfile, hdrift⟩ | ⟨_, hrequired⟩
  · exact ⟨lock, hfile, (drifts_eq_nil_iff lock working).mp hdrift⟩
  · cases hrequired

/-- A broken lockfile never passes, demanded or not. -/
theorem invalid_lock_fails (required : Bool) (working : Working) :
    exitCode (checkLock required .invalid working) ≠ 0 := by
  simp [checkLock, exitCode]

/-- A deleted contract or sidecar is drift, never a pass. -/
theorem missing_file_fails (required : Bool) (lock : Lock) (working : Working)
    (h : working.spec = none ∨ working.evidence = none) :
    exitCode (checkLock required (.present lock) working) ≠ 0 := by
  intro hzero
  rcases (exit_zero_iff required (.present lock) working).mp hzero with ⟨found, hfile, hdrift⟩ | ⟨hfile, _⟩
  · cases hfile
    obtain ⟨hs, he, _⟩ := (drifts_eq_nil_iff lock working).mp hdrift
    rcases h with h | h <;> simp_all
  · cases hfile

/-! ## Reporting -/

/-- Every difference is reported, and nothing else is. -/
theorem mem_drifts (lock : Lock) (working : Working) (drift : Drift) :
    drift ∈ drifts lock working ↔
      match drift with
      | .spec => working.spec ≠ some lock.spec
      | .evidence => working.evidence ≠ some lock.evidence
      | .fingerprintVersion => working.fingerprintVersion ≠ lock.fingerprintVersion := by
  unfold drifts
  by_cases hf : working.fingerprintVersion = lock.fingerprintVersion <;>
    by_cases he : working.evidence = some lock.evidence <;>
      by_cases hs : working.spec = some lock.spec <;> cases drift <;> simp [hf, he, hs]

/-- A drifted outcome carries the whole list. -/
theorem drifted_reports_all {required : Bool} {lock : Lock} {working : Working} {first : Drift}
    {rest : List Drift} (h : checkLock required (.present lock) working = .drifted first rest) :
    first :: rest = drifts lock working := by
  unfold checkLock at h
  cases hd : drifts lock working <;> simp_all

/-! ## Writing a lock -/

/-- Round trip: a contract matches the lock just written over it. -/
theorem written_lock_matches {working : Working} {commit : Option Nat} {nascaVersion : Nat}
    {lock : Lock} (h : writeLock working commit nascaVersion = some lock) (required : Bool) :
    checkLock required (.present lock) working = .matched := by
  rw [matched_iff]
  unfold writeLock at h
  split at h
  · next spec evidence hspec hevidence =>
    cases h
    exact ⟨hspec, hevidence, rfl⟩
  · cases h

/-- A lock is written exactly when both files exist. -/
theorem writeLock_isSome_iff (working : Working) (commit : Option Nat) (nascaVersion : Nat) :
    (writeLock working commit nascaVersion).isSome = true ↔
      working.spec.isSome = true ∧ working.evidence.isSome = true := by
  unfold writeLock
  cases working.spec <;> cases working.evidence <;> simp

/-- The commit and Nasca version in the lockfile never decide the outcome. -/
theorem provenance_is_not_compared (required : Bool) (lock : Lock) (working : Working)
    (commit : Option Nat) (nascaVersion : Nat) :
    checkLock required (.present { lock with commit, nascaVersion }) working =
      checkLock required (.present lock) working := rfl

/-! ## Exit codes -/

/-- Which code a drift has: the fingerprint version's, else the evidence's,
else the contract's. -/
theorem drift_exit_priority (required : Bool) (lock : Lock) (working : Working) :
    exitCode (checkLock required (.present lock) working) =
      if working.fingerprintVersion ≠ lock.fingerprintVersion then 5
      else if working.evidence ≠ some lock.evidence then 4
      else if working.spec ≠ some lock.spec then 3
      else 0 := by
  unfold checkLock drifts
  by_cases hf : working.fingerprintVersion = lock.fingerprintVersion <;>
    by_cases he : working.evidence = some lock.evidence <;>
      by_cases hs : working.spec = some lock.spec <;> simp [hf, he, hs, exitCode]

/-- Combining results hides neither failure. -/
theorem combinedExit_eq_zero_iff (own : Nat) (outcome : Outcome) :
    combinedExit own outcome = 0 ↔ own = 0 ∧ exitCode outcome = 0 := by
  unfold combinedExit
  by_cases h : exitCode outcome = 0 <;> simp [h]

end Nasca.Lock
