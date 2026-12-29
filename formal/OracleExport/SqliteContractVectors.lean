/-
# Oracle vectors for `SqliteContract.lean`

* `modelSqliteFingerprint` over empty, unsorted, permuted, duplicate-key
  (keep-first tables/columns/indexes and deduplicated FKs), already-canonical
  (idempotence), and minimal specs.
* `modelDiffSqliteFingerprints` over equal, permuted, dropped/added/flag-changed
  tables, dropped/added/changed columns, dropped/added foreign keys,
  dropped/added/changed indexes, added/missing/changed migration ledgers,
  added/missing/changed PRAGMAs, multi-delta combined, and non-canonical
  ordering-only fallback pairs.
* `modelValidatePragmas` over exact WAL, higher durability/timeout thresholds,
  non-WAL journal modes, low synchronous modes, foreign-keys disabled vs
  optional, low busy timeout, and all-violations combined.
* `modelCompareLedger` over exact and prefixMatch modes covering self-match,
  prefix extension, shorter/diverged history, table/column/appliedAt mismatches,
  and empty histories.
* `modelSqlitePortGate` over zero-flag pass/fail, runtime pass/drift (PRAGMA,
  ledger exact/prefix, missing observed fields, `integrityOk = false`),
  relaxation flags (`allowAdded`, `allowMissing`, `skipEvidence`, `acceptSkew`),
  and precedence (`skew (5) > missing evidence (4) > drift (3) > pass (0)`).
-/
import NascaProofs.SqliteContract
import OracleExport.FingerprintVectors
import OracleExport.PortGateVectors
import OracleExport.Gen

namespace Nasca.Oracle.SqliteContractVectors

open Lean Nasca.SqliteContract Nasca.PortGate Nasca.Oracle
open Nasca.Oracle.FingerprintVectors (deltaClassName)
open Nasca.Oracle.PortGateVectors
  (flagsJson gateDecisionJson allowAddedFlags allowMissingFlags bothAllowFlags
   skipEvidenceFlags acceptSkew12 acceptSkew13 acceptSkew21)

def typeAffinityName : TypeAffinity → String
  | .integer => "integer"
  | .text => "text"
  | .real => "real"
  | .blob => "blob"
  | .numeric => "numeric"

def fkActionName : FkAction → String
  | .noAction => "noAction"
  | .restrict => "restrict"
  | .setNull => "setNull"
  | .setDefault => "setDefault"
  | .cascade => "cascade"

def journalModeName : JournalMode → String
  | .delete => "delete"
  | .truncate => "truncate"
  | .persist => "persist"
  | .memory => "memory"
  | .wal => "wal"
  | .off => "off"

def synchronousModeName : SynchronousMode → String
  | .off => "off"
  | .normal => "normal"
  | .full => "full"
  | .extra => "extra"

def ledgerMatchModeName : LedgerMatchMode → String
  | .exact => "exact"
  | .prefixMatch => "prefixMatch"

def pragmaViolationName : PragmaViolation → String
  | .journalModeMismatch => "journalModeMismatch"
  | .synchronousTooLow => "synchronousTooLow"
  | .foreignKeysDisabled => "foreignKeysDisabled"
  | .busyTimeoutTooLow => "busyTimeoutTooLow"

def ledgerViolationName : LedgerViolation → String
  | .tableNameMismatch => "tableNameMismatch"
  | .versionColMismatch => "versionColMismatch"
  | .appliedAtColMismatch => "appliedAtColMismatch"
  | .versionHistoryMismatch => "versionHistoryMismatch"

def columnSpecJson (c : ColumnSpec) : Json :=
  Json.mkObj [
    ("name", toJson c.name),
    ("typeAffinity", toJson (typeAffinityName c.typeAffinity)),
    ("nullable", toJson c.nullable),
    ("primaryKey", toJson c.primaryKey),
    ("unique", toJson c.unique),
    ("hasDefault", toJson c.hasDefault),
    ("defaultTag", optNatJson c.defaultTag)
  ]

def foreignKeySpecJson (fk : ForeignKeySpec) : Json :=
  Json.mkObj [
    ("fromCols", toJson fk.fromCols),
    ("refTable", toJson fk.refTable),
    ("refCols", toJson fk.refCols),
    ("onDelete", toJson (fkActionName fk.onDelete)),
    ("onUpdate", toJson (fkActionName fk.onUpdate))
  ]

def indexSpecJson (idx : IndexSpec) : Json :=
  Json.mkObj [
    ("name", toJson idx.name),
    ("table", toJson idx.table),
    ("cols", toJson idx.cols),
    ("isUnique", toJson idx.isUnique),
    ("isPartial", toJson idx.isPartial)
  ]

def tableSpecJson (t : TableSpec) : Json :=
  Json.mkObj [
    ("name", toJson t.name),
    ("columns", arr (t.columns.map columnSpecJson)),
    ("foreignKeys", arr (t.foreignKeys.map foreignKeySpecJson)),
    ("indexes", arr (t.indexes.map indexSpecJson)),
    ("withoutRowid", toJson t.withoutRowid),
    ("strict", toJson t.strict)
  ]

def migrationLedgerSpecJson (l : MigrationLedgerSpec) : Json :=
  Json.mkObj [
    ("tableName", toJson l.tableName),
    ("versionCol", toJson l.versionCol),
    ("appliedAtCol", optNatJson l.appliedAtCol),
    ("versions", toJson l.versions)
  ]

def optLedgerJson : Option MigrationLedgerSpec → Json
  | none => Json.null
  | some l => migrationLedgerSpecJson l

def pragmaSpecJson (p : PragmaSpec) : Json :=
  Json.mkObj [
    ("journalMode", toJson (journalModeName p.journalMode)),
    ("synchronous", toJson (synchronousModeName p.synchronous)),
    ("foreignKeysOn", toJson p.foreignKeysOn),
    ("busyTimeoutMinMs", toJson p.busyTimeoutMinMs)
  ]

def optPragmaSpecJson : Option PragmaSpec → Json
  | none => Json.null
  | some p => pragmaSpecJson p

def sqliteContractSpecJson (spec : SqliteContractSpec) : Json :=
  Json.mkObj [
    ("version", toJson spec.version),
    ("tables", arr (spec.tables.map tableSpecJson)),
    ("ledger", optLedgerJson spec.ledger),
    ("pragmas", optPragmaSpecJson spec.pragmas)
  ]

def deltaTargetJson : ModelSqliteDeltaTarget → Json
  | .table t => arr [toJson "table", toJson t]
  | .column t c => arr [toJson "column", toJson t, toJson c]
  | .foreignKey t r => arr [toJson "foreignKey", toJson t, toJson r]
  | .index t i => arr [toJson "index", toJson t, toJson i]
  | .migrationLedger => toJson "migrationLedger"
  | .pragma => toJson "pragma"

def sqliteDeltaJson (d : ModelSqliteDelta) : Json :=
  Json.mkObj [
    ("deltaClass", toJson (deltaClassName d.deltaClass)),
    ("target", deltaTargetJson d.target)
  ]

def observedPragmasJson (o : ObservedPragmas) : Json :=
  Json.mkObj [
    ("journalMode", toJson (journalModeName o.journalMode)),
    ("synchronous", toJson (synchronousModeName o.synchronous)),
    ("foreignKeysOn", toJson o.foreignKeysOn),
    ("busyTimeoutMs", toJson o.busyTimeoutMs)
  ]

def optObservedPragmasJson : Option ObservedPragmas → Json
  | none => Json.null
  | some o => observedPragmasJson o

def portEvidenceJson (ev : SqlitePortEvidence) : Json :=
  Json.mkObj [
    ("required", toJson ev.required),
    ("covered", toJson ev.covered),
    ("stale", toJson ev.stale)
  ]

def optPortEvidenceJson : Option SqlitePortEvidence → Json
  | none => Json.null
  | some ev => portEvidenceJson ev

def runtimeCheckJson (r : SqliteRuntimeCheck) : Json :=
  Json.mkObj [
    ("observedPragmas", optObservedPragmasJson r.observedPragmas),
    ("observedLedger", optLedgerJson r.observedLedger),
    ("ledgerMode", toJson (ledgerMatchModeName r.ledgerMode)),
    ("integrityOk", toJson r.integrityOk)
  ]

def optRuntimeCheckJson : Option SqliteRuntimeCheck → Json
  | none => Json.null
  | some r => runtimeCheckJson r

/-! ## Sample specifications and fingerprints -/

def colId : ColumnSpec := {
  name := 1, typeAffinity := .integer, nullable := false,
  primaryKey := true, unique := false, hasDefault := false, defaultTag := none
}

def colEmail : ColumnSpec := {
  name := 2, typeAffinity := .text, nullable := false,
  primaryKey := false, unique := true, hasDefault := false, defaultTag := none
}

def colCreated : ColumnSpec := {
  name := 3, typeAffinity := .text, nullable := false,
  primaryKey := false, unique := false, hasDefault := true, defaultTag := some 701
}

def colUserId : ColumnSpec := {
  name := 10, typeAffinity := .integer, nullable := false,
  primaryKey := false, unique := false, hasDefault := false, defaultTag := none
}

def colAmount : ColumnSpec := {
  name := 11, typeAffinity := .real, nullable := true,
  primaryKey := false, unique := false, hasDefault := true, defaultTag := some 702
}

def fkOrdersUser : ForeignKeySpec := {
  fromCols := [10], refTable := 100, refCols := [1],
  onDelete := .cascade, onUpdate := .noAction
}

def fkOrdersAudit : ForeignKeySpec := {
  fromCols := [10, 1], refTable := 300, refCols := [1, 2],
  onDelete := .restrict, onUpdate := .setNull
}

def idxUsersEmail : IndexSpec := {
  name := 50, table := 100, cols := [2], isUnique := true, isPartial := false
}

def idxOrdersUserAmt : IndexSpec := {
  name := 60, table := 200, cols := [10, 11], isUnique := false, isPartial := true
}

def idxOrdersPrimary : IndexSpec := {
  name := 55, table := 200, cols := [1], isUnique := true, isPartial := false
}

def tblUsers : TableSpec := {
  name := 100,
  columns := [colCreated, colId, colEmail],
  foreignKeys := [],
  indexes := [idxUsersEmail],
  withoutRowid := false,
  strict := true
}

def tblOrders : TableSpec := {
  name := 200,
  columns := [colAmount, colId, colUserId],
  foreignKeys := [fkOrdersAudit, fkOrdersUser],
  indexes := [idxOrdersUserAmt, idxOrdersPrimary],
  withoutRowid := true,
  strict := false
}

def baseLedger : MigrationLedgerSpec := {
  tableName := 900, versionCol := 901, appliedAtCol := some 902,
  versions := [1, 2, 3]
}

def basePragmas : PragmaSpec := {
  journalMode := .wal, synchronous := .normal,
  foreignKeysOn := true, busyTimeoutMinMs := 5000
}

def emptySpec : SqliteContractSpec := {
  version := 1, tables := [], ledger := none, pragmas := none
}

def baseSpec : SqliteContractSpec := {
  version := 1,
  tables := [tblOrders, tblUsers],
  ledger := some baseLedger,
  pragmas := some basePragmas
}

def permutedSpec : SqliteContractSpec := {
  version := 1,
  tables := [
    { tblUsers with columns := [colEmail, colCreated, colId] },
    { tblOrders with
      columns := [colUserId, colAmount, colId],
      foreignKeys := [fkOrdersUser, fkOrdersAudit],
      indexes := [idxOrdersPrimary, idxOrdersUserAmt] }
  ],
  ledger := some baseLedger,
  pragmas := some basePragmas
}

def duplicateSpec : SqliteContractSpec := {
  version := 1,
  tables := [
    tblOrders,
    { tblOrders with strict := true },
    { tblUsers with
      columns := [colCreated, colId, { colId with nullable := true }, colEmail],
      indexes := [idxUsersEmail, { idxUsersEmail with isPartial := true }] }
  ],
  ledger := some baseLedger,
  pragmas := some basePragmas
}

def minimalSpec : SqliteContractSpec := {
  version := 1,
  tables := [{ tblUsers with foreignKeys := [fkOrdersUser, fkOrdersUser] }],
  ledger := none,
  pragmas := none
}

def baseFp : SqliteContractSpec := modelSqliteFingerprint baseSpec
def permFp : SqliteContractSpec := modelSqliteFingerprint permutedSpec
def dupFp : SqliteContractSpec := modelSqliteFingerprint duplicateSpec

def tblExtra : TableSpec := {
  name := 300,
  columns := [colId],
  foreignKeys := [],
  indexes := [],
  withoutRowid := false,
  strict := true
}

def droppedTableFp : SqliteContractSpec :=
  { baseFp with tables := baseFp.tables.filter (fun t => t.name != 200) }

def addedTableFp : SqliteContractSpec :=
  { baseFp with tables := baseFp.tables ++ [tblExtra] }

def tableFlagChangedFp : SqliteContractSpec :=
  { baseFp with
    tables := baseFp.tables.map fun t =>
      if t.name = 100 then { t with strict := false } else t }

def colChangedFp : SqliteContractSpec :=
  { baseFp with
    tables := baseFp.tables.map fun t =>
      if t.name = 100 then
        { t with columns := t.columns.map fun c =>
            if c.name = 2 then { c with nullable := true } else c }
      else t }

def colDroppedFp : SqliteContractSpec :=
  { baseFp with
    tables := baseFp.tables.map fun t =>
      if t.name = 100 then
        { t with columns := t.columns.filter (fun c => c.name != 3) }
      else t }

def colAddedFp : SqliteContractSpec :=
  { baseFp with
    tables := baseFp.tables.map fun t =>
      if t.name = 100 then
        { t with columns := t.columns ++ [{ colAmount with name := 9 }] }
      else t }

def fkChangedFp : SqliteContractSpec :=
  { baseFp with
    tables := baseFp.tables.map fun t =>
      if t.name = 200 then
        { t with foreignKeys := [{ fkOrdersUser with onDelete := .setNull }, fkOrdersAudit] }
      else t }

def idxChangedFp : SqliteContractSpec :=
  { baseFp with
    tables := baseFp.tables.map fun t =>
      if t.name = 200 then
        { t with indexes := t.indexes.map fun i =>
            if i.name = 60 then { i with isUnique := true } else i }
      else t }

def ledgerRemovedFp : SqliteContractSpec := { baseFp with ledger := none }
def ledgerChangedFp : SqliteContractSpec :=
  { baseFp with ledger := some { baseLedger with versions := [1, 2, 3, 4] } }
def pragmaRemovedFp : SqliteContractSpec := { baseFp with pragmas := none }
def pragmaChangedFp : SqliteContractSpec :=
  { baseFp with pragmas := some { basePragmas with busyTimeoutMinMs := 10000 } }

def nonCanonTablesFp : SqliteContractSpec :=
  { baseFp with tables := baseFp.tables.reverse }

def nonCanonColsFp : SqliteContractSpec :=
  { baseFp with
    tables := baseFp.tables.map fun t =>
      if t.name = 100 then { t with columns := t.columns.reverse } else t }

def fingerprintSamples : List SqliteContractSpec := [
  emptySpec,
  baseSpec,
  permutedSpec,
  duplicateSpec,
  baseFp,
  minimalSpec
]

def diffCases : List (SqliteContractSpec × SqliteContractSpec) := [
  (baseFp, baseFp),
  (baseFp, permFp),
  (baseFp, dupFp),
  (baseFp, droppedTableFp),
  (baseFp, addedTableFp),
  (baseFp, tableFlagChangedFp),
  (baseFp, colChangedFp),
  (baseFp, colDroppedFp),
  (baseFp, colAddedFp),
  (baseFp, fkChangedFp),
  (baseFp, idxChangedFp),
  (baseFp, ledgerRemovedFp),
  (ledgerRemovedFp, baseFp),
  (baseFp, ledgerChangedFp),
  (baseFp, pragmaRemovedFp),
  (pragmaRemovedFp, baseFp),
  (baseFp, pragmaChangedFp),
  (baseFp, nonCanonTablesFp),
  (baseFp, nonCanonColsFp)
]

/-! ## PRAGMA validation samples -/

def obsExact : ObservedPragmas := {
  journalMode := .wal, synchronous := .normal,
  foreignKeysOn := true, busyTimeoutMs := 5000
}

def obsHigher : ObservedPragmas := {
  journalMode := .wal, synchronous := .full,
  foreignKeysOn := true, busyTimeoutMs := 10000
}

def obsExtra : ObservedPragmas := {
  journalMode := .wal, synchronous := .extra,
  foreignKeysOn := true, busyTimeoutMs := 30000
}

def obsDelete : ObservedPragmas := { obsExact with journalMode := .delete }
def obsLowSync : ObservedPragmas := { obsExact with synchronous := .off }
def obsNoFk : ObservedPragmas := { obsExact with foreignKeysOn := false }
def obsLowBusy : ObservedPragmas := { obsExact with busyTimeoutMs := 4999 }
def obsAllBad : ObservedPragmas := {
  journalMode := .memory, synchronous := .off,
  foreignKeysOn := false, busyTimeoutMs := 0
}

def pragmaFullReq : PragmaSpec := { basePragmas with synchronous := .full }
def pragmaFkOptionalReq : PragmaSpec := { basePragmas with foreignKeysOn := false }

def pragmaCases : List (PragmaSpec × ObservedPragmas) := [
  (basePragmas, obsExact),
  (basePragmas, obsHigher),
  (basePragmas, obsExtra),
  (basePragmas, obsDelete),
  (basePragmas, obsLowSync),
  (basePragmas, obsNoFk),
  (basePragmas, obsLowBusy),
  (basePragmas, obsAllBad),
  (pragmaFullReq, obsExact),
  (pragmaFullReq, obsHigher),
  (pragmaFkOptionalReq, obsNoFk),
  (pragmaFkOptionalReq, obsExact)
]

/-! ## Migration ledger comparison samples -/

def ledgerExtended : MigrationLedgerSpec := { baseLedger with versions := [1, 2, 3, 4, 5] }
def ledgerShorter : MigrationLedgerSpec := { baseLedger with versions := [1, 2] }
def ledgerDiverged : MigrationLedgerSpec := { baseLedger with versions := [1, 9, 3] }
def ledgerWrongTable : MigrationLedgerSpec := { baseLedger with tableName := 999 }
def ledgerWrongVerCol : MigrationLedgerSpec := { baseLedger with versionCol := 998 }
def ledgerNoAppliedAt : MigrationLedgerSpec := { baseLedger with appliedAtCol := none }
def ledgerEmpty : MigrationLedgerSpec := { baseLedger with versions := [] }

def ledgerCases : List (LedgerMatchMode × MigrationLedgerSpec × MigrationLedgerSpec) := [
  (.exact, baseLedger, baseLedger),
  (.prefixMatch, baseLedger, baseLedger),
  (.exact, baseLedger, ledgerExtended),
  (.prefixMatch, baseLedger, ledgerExtended),
  (.exact, baseLedger, ledgerShorter),
  (.prefixMatch, baseLedger, ledgerShorter),
  (.exact, baseLedger, ledgerDiverged),
  (.prefixMatch, baseLedger, ledgerDiverged),
  (.exact, baseLedger, ledgerWrongTable),
  (.prefixMatch, baseLedger, ledgerWrongTable),
  (.exact, baseLedger, ledgerWrongVerCol),
  (.exact, baseLedger, ledgerNoAppliedAt),
  (.prefixMatch, ledgerEmpty, baseLedger),
  (.exact, ledgerEmpty, ledgerEmpty)
]

/-! ## Port-gate samples -/

def evValid : SqlitePortEvidence := { required := [1, 2], covered := [2, 1, 9], stale := [] }
def evUncovered : SqlitePortEvidence := { required := [1, 2], covered := [1], stale := [] }
def evStale : SqlitePortEvidence := { required := [1, 2], covered := [1, 2], stale := [2] }

def rtOkExact : SqliteRuntimeCheck := {
  observedPragmas := some obsHigher,
  observedLedger := some baseLedger,
  ledgerMode := .exact,
  integrityOk := true
}

def rtOkPrefix : SqliteRuntimeCheck := {
  observedPragmas := some obsExact,
  observedLedger := some ledgerExtended,
  ledgerMode := .prefixMatch,
  integrityOk := true
}

def rtBadIntegrity : SqliteRuntimeCheck := { rtOkExact with integrityOk := false }
def rtBadPragma : SqliteRuntimeCheck := { rtOkExact with observedPragmas := some obsDelete }
def rtMissingPragma : SqliteRuntimeCheck := { rtOkExact with observedPragmas := none }
def rtBadLedgerExact : SqliteRuntimeCheck := { rtOkExact with observedLedger := some ledgerExtended }
def rtMissingLedger : SqliteRuntimeCheck := { rtOkExact with observedLedger := none }

def v2Fp : SqliteContractSpec := { baseFp with version := 2 }
def v2DriftFp : SqliteContractSpec := { colChangedFp with version := 2 }

def portGateCases :
    List (Flags × SqliteContractSpec × SqliteContractSpec × Option SqlitePortEvidence × Option SqliteRuntimeCheck) := [
  -- Pass cases (exit 0)
  (zeroFlags, baseFp, baseFp, some evValid, none),
  (zeroFlags, baseFp, permFp, some evValid, some rtOkExact),
  (zeroFlags, baseFp, baseFp, some evValid, some rtOkPrefix),
  -- Precedence 1: skew (exit 5) beats missing evidence & structural/runtime drift
  (zeroFlags, baseFp, v2Fp, some evValid, none),
  (zeroFlags, baseFp, v2DriftFp, none, some rtBadIntegrity),
  (acceptSkew12, baseFp, v2Fp, some evValid, some rtOkExact),
  (acceptSkew13, baseFp, v2Fp, some evValid, none),
  (acceptSkew21, baseFp, v2Fp, some evValid, none),
  -- Precedence 2: missing/uncovered/stale evidence (exit 4) beats drift
  (zeroFlags, baseFp, colChangedFp, none, some rtBadIntegrity),
  (zeroFlags, baseFp, baseFp, some evUncovered, some rtBadPragma),
  (zeroFlags, baseFp, baseFp, some evStale, none),
  (acceptSkew12, baseFp, v2DriftFp, none, some rtBadIntegrity),
  (skipEvidenceFlags, baseFp, baseFp, none, some rtOkExact),
  -- Precedence 3: structural drift (exit 3) and relaxation flags
  (zeroFlags, baseFp, addedTableFp, some evValid, none),
  (allowAddedFlags, baseFp, addedTableFp, some evValid, none),
  (allowMissingFlags, baseFp, addedTableFp, some evValid, none),
  (zeroFlags, baseFp, droppedTableFp, some evValid, none),
  (allowMissingFlags, baseFp, droppedTableFp, some evValid, none),
  (zeroFlags, baseFp, colChangedFp, some evValid, none),
  (bothAllowFlags, baseFp, colChangedFp, some evValid, none),
  -- Precedence 3: runtime PRAGMA / ledger / integrity drift (exit 3)
  (zeroFlags, baseFp, baseFp, some evValid, some rtBadIntegrity),
  (zeroFlags, baseFp, baseFp, some evValid, some rtBadPragma),
  (zeroFlags, baseFp, baseFp, some evValid, some rtMissingPragma),
  (zeroFlags, baseFp, baseFp, some evValid, some rtBadLedgerExact),
  (zeroFlags, baseFp, baseFp, some evValid, some rtMissingLedger),
  -- Minimal contract without required pragmas/ledger accepts missing runtime fields
  (zeroFlags, modelSqliteFingerprint minimalSpec, modelSqliteFingerprint minimalSpec,
    some evValid, some { observedPragmas := none, observedLedger := none, ledgerMode := .exact, integrityOk := true })
]

def vectors : Vectors := {
  model := "SqliteContract"
  leanFile := "SqliteContract"
  notes := [
    encodingNote,
    "TypeAffinity is \"integer\"|\"text\"|\"real\"|\"blob\"|\"numeric\"; FkAction is \"noAction\"|\"restrict\"|\"setNull\"|\"setDefault\"|\"cascade\".",
    "JournalMode is \"delete\"|\"truncate\"|\"persist\"|\"memory\"|\"wal\"|\"off\"; SynchronousMode is \"off\"|\"normal\"|\"full\"|\"extra\".",
    "ModelSqliteDeltaTarget is [\"table\", Nat] | [\"column\", Nat, Nat] | [\"foreignKey\", Nat, Nat] | [\"index\", Nat, Nat] | \"migrationLedger\" | \"pragma\".",
    "PragmaViolation is \"journalModeMismatch\"|\"synchronousTooLow\"|\"foreignKeysDisabled\"|\"busyTimeoutTooLow\".",
    "LedgerMatchMode is \"exact\"|\"prefixMatch\"; LedgerViolation is \"tableNameMismatch\"|\"versionColMismatch\"|\"appliedAtColMismatch\"|\"versionHistoryMismatch\".",
    "modelDiffSqliteFingerprints input: {\"from\": SqliteContractSpec, \"to\": SqliteContractSpec}; modelValidatePragmas input: {\"required\": PragmaSpec, \"observed\": ObservedPragmas}; modelCompareLedger input: {\"mode\": LedgerMatchMode, \"expected\": MigrationLedgerSpec, \"actual\": MigrationLedgerSpec}; modelSqlitePortGate input: {\"flags\": Flags, \"from\": SqliteContractSpec, \"to\": SqliteContractSpec, \"evidence\": Option SqlitePortEvidence, \"runtime\": Option SqliteRuntimeCheck}."
  ]
  fns := [
    { lean := "modelSqliteFingerprint", rust := "model_sqlite_fingerprint",
      cases := fingerprintSamples.map fun spec =>
        case (sqliteContractSpecJson spec) (sqliteContractSpecJson (modelSqliteFingerprint spec)) },
    { lean := "modelDiffSqliteFingerprints", rust := "model_diff_sqlite_fingerprints",
      cases := diffCases.map fun (fromFp, toFp) =>
        case (Json.mkObj [("from", sqliteContractSpecJson fromFp), ("to", sqliteContractSpecJson toFp)])
          (arr ((modelDiffSqliteFingerprints fromFp toFp).map sqliteDeltaJson)) },
    { lean := "modelValidatePragmas", rust := "model_validate_pragmas",
      cases := pragmaCases.map fun (req, obs) =>
        case (Json.mkObj [("required", pragmaSpecJson req), ("observed", observedPragmasJson obs)])
          (arr ((modelValidatePragmas req obs).map fun v => toJson (pragmaViolationName v))) },
    { lean := "modelCompareLedger", rust := "model_compare_ledger",
      cases := ledgerCases.map fun (mode, exp, act) =>
        case (Json.mkObj [
            ("mode", toJson (ledgerMatchModeName mode)),
            ("expected", migrationLedgerSpecJson exp),
            ("actual", migrationLedgerSpecJson act)
          ])
          (arr ((modelCompareLedger mode exp act).map fun v => toJson (ledgerViolationName v))) },
    { lean := "modelSqlitePortGate", rust := "model_sqlite_port_gate",
      cases := portGateCases.map fun (flags, fromFp, toFp, ev, rt) =>
        case (Json.mkObj [
            ("flags", flagsJson flags),
            ("from", sqliteContractSpecJson fromFp),
            ("to", sqliteContractSpecJson toFp),
            ("evidence", optPortEvidenceJson ev),
            ("runtime", optRuntimeCheckJson rt)
          ])
          (gateDecisionJson (modelSqlitePortGate flags fromFp toFp ev rt)) }
  ]
}

end Nasca.Oracle.SqliteContractVectors
