/-
# Oracle vectors for `Lock.lean`

Every pairing of the lockfiles and the working files below, with and without
`--locked`: absent, invalid and present locks; files that match, differ or are
missing; and both fingerprint versions.
-/
import NascaProofs.Lock
import OracleExport.Gen

namespace Nasca.Oracle.LockVectors

open Lean Nasca.Lock Nasca.Oracle

def driftName : Drift → String
  | .fingerprintVersion => "fingerprintVersion"
  | .evidence => "evidence"
  | .spec => "spec"

def driftsJson (drifts : List Drift) : Json :=
  arr (drifts.map fun drift => toJson (driftName drift))

def lockJson (lock : Lock) : Json :=
  Json.mkObj [("spec", toJson lock.spec), ("evidence", toJson lock.evidence),
    ("fingerprintVersion", toJson lock.fingerprintVersion), ("commit", optNatJson lock.commit),
    ("nascaVersion", toJson lock.nascaVersion)]

def lockFileJson : LockFile → Json
  | .absent => toJson "absent"
  | .invalid => toJson "invalid"
  | .present lock => arr [toJson "present", lockJson lock]

def workingJson (working : Working) : Json :=
  Json.mkObj [("spec", optNatJson working.spec), ("evidence", optNatJson working.evidence),
    ("fingerprintVersion", toJson working.fingerprintVersion)]

def outcomeJson : Outcome → Json
  | .notLocked => toJson "notLocked"
  | .matched => toJson "matched"
  | .missingLock => toJson "missingLock"
  | .invalidLock => toJson "invalidLock"
  | .drifted first rest => arr [toJson "drifted", toJson (driftName first), driftsJson rest]

def workings : List Working :=
  [none, some 10, some 11].flatMap fun spec => [none, some 20, some 21].flatMap fun evidence =>
    [1, 2].map fun version => ⟨spec, evidence, version⟩

def locks : List Lock :=
  [10, 11].flatMap fun spec => [20, 21].flatMap fun evidence => [1, 2].flatMap fun version =>
    [⟨spec, evidence, version, some 5, 7⟩, ⟨spec, evidence, version, none, 8⟩]

def lockFiles : List LockFile := [.absent, .invalid] ++ locks.map .present

def outcomes : List Outcome := [.notLocked, .matched, .missingLock, .invalidLock] ++
  [.fingerprintVersion, .evidence, .spec].flatMap fun first =>
    [[], [.evidence], [.spec], [.evidence, .spec]].map (.drifted first)

def vectors : Vectors := {
  model := "Lock"
  leanFile := "formal/NascaProofs/Lock.lean"
  notes := ["Digests, versions and commits are opaque natural numbers. A null working file does not exist, and a null written lock is a refused write. A lockfile is \"absent\", \"invalid\" or [\"present\", lock]; a drifted outcome is [\"drifted\", first, rest]."]
  fns := [
    { lean := "writeLock", rust := "write_lock",
      cases := workings.flatMap fun working => [none, some 5].map fun commit =>
        case (Json.mkObj [("working", workingJson working), ("commit", optNatJson commit),
          ("nascaVersion", toJson 7)])
          (match writeLock working commit 7 with
            | none => Json.null
            | some lock => lockJson lock) },
    { lean := "checkLock", rust := "check_lock",
      cases := [false, true].flatMap fun required => lockFiles.flatMap fun file =>
        workings.map fun working =>
          case (Json.mkObj [("required", toJson required), ("file", lockFileJson file),
            ("working", workingJson working)])
            (outcomeJson (checkLock required file working)) },
    { lean := "exitCode", rust := "exit_code",
      cases := outcomes.map fun outcome => case (outcomeJson outcome) (toJson (exitCode outcome)) },
    { lean := "combinedExit", rust := "combined_exit",
      cases := [0, 1, 2].flatMap fun own => outcomes.map fun outcome =>
        case (Json.mkObj [("own", toJson own), ("outcome", outcomeJson outcome)])
          (toJson (combinedExit own outcome)) }
  ]
}

end Nasca.Oracle.LockVectors
