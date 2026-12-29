/-
# SQLite / SQL schema and migration contract model

Models the pure contract representation, deterministic canonical fingerprinting,
classified structural diffing, runtime PRAGMA validation, migration ledger
comparison, and port-gate decision precedence for SQLite schema and migration
contracts (issue #221).

## Abstractions

* Table names, column names, index names, default expression tags, migration
  version identifiers, and evidence element identifiers are opaque `Nat`s.
* `TypeAffinity`, `FkAction`, `JournalMode`, and `SynchronousMode` model the
  finite SQLite schema and PRAGMA domains.
* `modelSqliteFingerprint` canonically sorts and deduplicates tables (keep-first
  per `TableSpec.name`), columns (keep-first per `ColumnSpec.name`), foreign
  keys (strictly ordered & deduplicated via `fkLt`), and indexes (keep-first
  per `IndexSpec.name`). Order-sensitive column sequences inside indexes and
  foreign keys, and ordered migration version lists, are preserved verbatim.
* `modelDiffSqliteFingerprints` classifies structural changes across tables,
  columns, foreign keys, indexes, migration ledger, and PRAGMAs into
  `ModelSqliteDelta` entries using `Nasca.Fingerprint.DeltaClass`.
* `modelValidatePragmas` enforces exact `journalMode` match (including WAL),
  `synchronous >= required`, `foreignKeysOn` when required, and
  `busyTimeoutMs >= busyTimeoutMinMs`.
* `modelCompareLedger` checks ledger table/column compatibility and either
  exact or prefix version-history match.
* `modelSqlitePortGate` combines version skew (`5`), missing/stale/uncovered
  evidence (`4`), and structural/pragma/ledger/integrity drift (`3`) against
  passing (`0`) via `Nasca.PortGate.decideGate`.

## Boundary

Not modelled here: SQL DDL parsing, `sqlite_master` / `PRAGMA table_info` /
`PRAGMA foreign_key_list` / `PRAGMA index_list` introspection, SQLite file I/O,
ORM/migration file discovery, or terminal/SARIF report rendering. Those stay in
Rust; this file proves the finite canonicalization, diff, PRAGMA, ledger, and
port-gate invariants over the extracted model.
-/
import NascaProofs.Fingerprint
import NascaProofs.PortGate
import NascaProofs.CliContract

namespace Nasca.SqliteContract

open Nasca.Fingerprint (DeltaClass)
open Nasca.PortGate
open Nasca.CliContract
  (StrictLinearOrder natLt natListLt natLt_strictLinearOrder natListLt_strictLinearOrder
   sortUniqueByOrder sortUniqueByOrder_strictlySorted sortUniqueByOrder_eq_of_perm
   mem_sortUniqueByOrder_iff sortUniqueByOrder_eq_of_mem_iff
   strictLinearOrder_eq_of_not_lt strictLinearOrder_asymm)

/-! ## Contract and fingerprint types -/

/-- SQLite column type affinity. -/
inductive TypeAffinity | integer | text | real | blob | numeric
  deriving DecidableEq, Repr

/-- Foreign-key referential action (`ON DELETE` / `ON UPDATE`). -/
inductive FkAction | noAction | restrict | setNull | setDefault | cascade
  deriving DecidableEq, Repr

/-- Canonical rank for `FkAction`. -/
def fkActionRank : FkAction → Nat
  | .noAction => 0 | .restrict => 1 | .setNull => 2 | .setDefault => 3 | .cascade => 4

/-- SQLite `PRAGMA journal_mode` setting. -/
inductive JournalMode | delete | truncate | persist | memory | wal | off
  deriving DecidableEq, Repr

/-- SQLite `PRAGMA synchronous` durability level. -/
inductive SynchronousMode | off | normal | full | extra
  deriving DecidableEq, Repr

/-- Durability rank for `SynchronousMode` (`off < normal < full < extra`). -/
def synchronousRank : SynchronousMode → Nat
  | .off => 0 | .normal => 1 | .full => 2 | .extra => 3

/-- Specification of a single SQLite table column. -/
structure ColumnSpec where
  name : Nat
  typeAffinity : TypeAffinity
  nullable : Bool
  primaryKey : Bool
  unique : Bool
  hasDefault : Bool
  defaultTag : Option Nat
  deriving DecidableEq, Repr

/-- Specification of a single SQLite foreign key constraint. -/
structure ForeignKeySpec where
  fromCols : List Nat
  refTable : Nat
  refCols : List Nat
  onDelete : FkAction
  onUpdate : FkAction
  deriving DecidableEq, Repr

/-- Specification of a single SQLite index. -/
structure IndexSpec where
  name : Nat
  table : Nat
  cols : List Nat
  isUnique : Bool
  isPartial : Bool
  deriving DecidableEq, Repr

/-- Specification of a single SQLite table. -/
structure TableSpec where
  name : Nat
  columns : List ColumnSpec
  foreignKeys : List ForeignKeySpec
  indexes : List IndexSpec
  withoutRowid : Bool
  strict : Bool
  deriving DecidableEq, Repr

/-- Specification of a schema migration ledger table and applied versions. -/
structure MigrationLedgerSpec where
  tableName : Nat
  versionCol : Nat
  appliedAtCol : Option Nat
  versions : List Nat
  deriving DecidableEq, Repr

/-- Required SQLite runtime PRAGMA contract. -/
structure PragmaSpec where
  journalMode : JournalMode
  synchronous : SynchronousMode
  foreignKeysOn : Bool
  busyTimeoutMinMs : Nat
  deriving DecidableEq, Repr

/-- Top-level SQLite schema and migration contract specification. -/
structure SqliteContractSpec where
  version : Nat
  tables : List TableSpec
  ledger : Option MigrationLedgerSpec
  pragmas : Option PragmaSpec
  deriving DecidableEq, Repr

/-- Target element identified by a SQLite structural delta. -/
inductive ModelSqliteDeltaTarget
  | table (tableName : Nat)
  | column (tableName : Nat) (columnName : Nat)
  | foreignKey (tableName : Nat) (refTable : Nat)
  | index (tableName : Nat) (indexName : Nat)
  | migrationLedger
  | pragma
  deriving DecidableEq, Repr

/-- One classified structural delta between two SQLite fingerprints. -/
structure ModelSqliteDelta where
  deltaClass : DeltaClass
  target : ModelSqliteDeltaTarget
  deriving DecidableEq, Repr

/-- Observed runtime PRAGMA values probed from a live SQLite database. -/
structure ObservedPragmas where
  journalMode : JournalMode
  synchronous : SynchronousMode
  foreignKeysOn : Bool
  busyTimeoutMs : Nat
  deriving DecidableEq, Repr

/-- Violation produced when observed PRAGMAs fail a `PragmaSpec`. -/
inductive PragmaViolation
  | journalModeMismatch | synchronousTooLow | foreignKeysDisabled | busyTimeoutTooLow
  deriving DecidableEq, Repr

/-- Comparison mode for migration ledger version histories. -/
inductive LedgerMatchMode | exact | prefixMatch
  deriving DecidableEq, Repr

/-- Violation produced when comparing two `MigrationLedgerSpec`s. -/
inductive LedgerViolation
  | tableNameMismatch | versionColMismatch | appliedAtColMismatch | versionHistoryMismatch
  deriving DecidableEq, Repr

/-- Evidence coverage summary for a SQLite contract port gate. -/
structure SqlitePortEvidence where
  required : List Nat
  covered : List Nat
  stale : List Nat
  deriving DecidableEq, Repr

/-- Optional live-database runtime verification results for the port gate. -/
structure SqliteRuntimeCheck where
  observedPragmas : Option ObservedPragmas
  observedLedger : Option MigrationLedgerSpec
  ledgerMode : LedgerMatchMode
  integrityOk : Bool
  deriving DecidableEq, Repr

/-! ## Canonical ordering and fingerprinting -/

/-- Lexicographic strict order on pairs from two component orders. -/
def lexLt {α β : Type} (ltA : α → α → Bool) (ltB : β → β → Bool)
    (x y : α × β) : Bool :=
  if ltA x.1 y.1 then true
  else if ltA y.1 x.1 then false
  else ltB x.2 y.2

/-- Canonical tuple key for a `ForeignKeySpec`. -/
def fkKey (fk : ForeignKeySpec) : Nat × List Nat × List Nat × Nat × Nat :=
  (fk.refTable, fk.fromCols, fk.refCols, fkActionRank fk.onDelete, fkActionRank fk.onUpdate)

/-- Strict lexicographic order on `ForeignKeySpec` by
`(refTable, fromCols, refCols, onDelete, onUpdate)`. -/
def fkLt (a b : ForeignKeySpec) : Bool :=
  lexLt natLt (lexLt natListLt (lexLt natListLt (lexLt natLt natLt))) (fkKey a) (fkKey b)

/-- Insert an item into a list strictly sorted by ascending `key : α → Nat`,
keeping the existing (earlier) entry on duplicate key. -/
def insertByNatKey {α : Type} (key : α → Nat) (item : α) : List α → List α
  | [] => [item]
  | head :: tail =>
    if key item < key head then item :: head :: tail
    else if key head < key item then head :: insertByNatKey key item tail
    else head :: tail

/-- Canonically transform, deduplicate (keep-first per `key`), and sort items
ascending by `key`. -/
def canonicalByNatKey {α : Type} (key : α → Nat) (norm : α → α) (xs : List α) : List α :=
  xs.foldl (fun acc x => insertByNatKey key (norm x) acc) []

/-- Canonically deduplicate (keep-first per `name`) and sort columns ascending
by `name`. -/
def canonicalColumns (cols : List ColumnSpec) : List ColumnSpec :=
  canonicalByNatKey (·.name) id cols

/-- Canonically sort and deduplicate foreign keys under `fkLt`. -/
def canonicalForeignKeys (fks : List ForeignKeySpec) : List ForeignKeySpec :=
  sortUniqueByOrder fkLt fks

/-- Canonically deduplicate (keep-first per `name`) and sort indexes ascending
by `name`. -/
def canonicalIndexes (idxs : List IndexSpec) : List IndexSpec :=
  canonicalByNatKey (·.name) id idxs

/-- Canonicalize all unordered child collections of a `TableSpec`. -/
def canonicalTable (t : TableSpec) : TableSpec :=
  { name := t.name,
    columns := canonicalColumns t.columns,
    foreignKeys := canonicalForeignKeys t.foreignKeys,
    indexes := canonicalIndexes t.indexes,
    withoutRowid := t.withoutRowid,
    strict := t.strict }

/-- Canonically transform, deduplicate (keep-first per `name`), and sort tables
ascending by `name`. -/
def canonicalTables (tables : List TableSpec) : List TableSpec :=
  canonicalByNatKey (·.name) canonicalTable tables

/-- Build the deterministic canonical fingerprint of a SQLite contract spec. -/
def modelSqliteFingerprint (spec : SqliteContractSpec) : SqliteContractSpec :=
  { version := spec.version,
    tables := canonicalTables spec.tables,
    ledger := spec.ledger,
    pragmas := spec.pragmas }

/-- Strictly increasing order on items by `key : α → Nat`. -/
def StrictlySortedByKey {α : Type} (key : α → Nat) : List α → Prop
  | [] => True
  | head :: tail =>
    (∀ x ∈ tail, key head < key x) ∧ StrictlySortedByKey key tail

/-- Keys uniquely identify items in a list. -/
def NatKeysUnique {α : Type} (key : α → Nat) (items : List α) : Prop :=
  ∀ a ∈ items, ∀ b ∈ items, key a = key b → a = b

/-! ## Structural SQLite diffing -/

/-- Whether any item in `xs` has `key x = target`. -/
def hasNatKey {α : Type} (key : α → Nat) (target : Nat) : List α → Bool
  | [] => false
  | x :: rest => if key x = target then true else hasNatKey key target rest

/-- First item in `xs` with `key x = target`. -/
def findByNatKey {α : Type} (key : α → Nat) (target : Nat) : List α → Option α
  | [] => none
  | x :: rest => if key x = target then some x else findByNatKey key target rest

/-- Whether a column `name` appears in a column list. -/
def hasColumnName (name : Nat) (cols : List ColumnSpec) : Bool :=
  hasNatKey ColumnSpec.name name cols

/-- First column matching `name`. -/
def findColumnByName (name : Nat) (cols : List ColumnSpec) : Option ColumnSpec :=
  findByNatKey ColumnSpec.name name cols

/-- Unfiltered column diff body for a single table. -/
def columnDiffBase (tableName : Nat) (fromCols toCols : List ColumnSpec) :
    List ModelSqliteDelta :=
  let missing :=
    (fromCols.filter (fun c => !hasColumnName c.name toCols)).map
      (fun c => { deltaClass := .missing, target := .column tableName c.name })
  let added :=
    (toCols.filter (fun c => !hasColumnName c.name fromCols)).map
      (fun c => { deltaClass := .added, target := .column tableName c.name })
  let changed :=
    (fromCols.filter (fun c =>
      match findColumnByName c.name toCols with
      | none => false
      | some candidate => decide (candidate ≠ c))).map
      (fun c => { deltaClass := .changed, target := .column tableName c.name })
  missing ++ added ++ changed

/-- Diff column lists of a table, with a non-empty fallback for non-canonical
ordering or duplicate differences. -/
def diffColumns (tableName : Nat) (fromCols toCols : List ColumnSpec) :
    List ModelSqliteDelta :=
  if fromCols = toCols then []
  else
    let base := columnDiffBase tableName fromCols toCols
    if base.isEmpty then [{ deltaClass := .changed, target := .column tableName 0 }]
    else base

/-- Unfiltered foreign-key diff body for a single table. -/
def foreignKeyDiffBase (tableName : Nat) (fromFks toFks : List ForeignKeySpec) :
    List ModelSqliteDelta :=
  let missing :=
    (fromFks.filter (fun fk => !toFks.contains fk)).map
      (fun fk => { deltaClass := .missing, target := .foreignKey tableName fk.refTable })
  let added :=
    (toFks.filter (fun fk => !fromFks.contains fk)).map
      (fun fk => { deltaClass := .added, target := .foreignKey tableName fk.refTable })
  missing ++ added

/-- Diff foreign-key lists of a table, with a non-empty fallback for
non-canonical ordering or duplicate differences. -/
def diffForeignKeys (tableName : Nat) (fromFks toFks : List ForeignKeySpec) :
    List ModelSqliteDelta :=
  if fromFks = toFks then []
  else
    let base := foreignKeyDiffBase tableName fromFks toFks
    if base.isEmpty then [{ deltaClass := .changed, target := .foreignKey tableName 0 }]
    else base

/-- Whether an index `name` appears in an index list. -/
def hasIndexName (name : Nat) (idxs : List IndexSpec) : Bool :=
  hasNatKey IndexSpec.name name idxs

/-- First index matching `name`. -/
def findIndexByName (name : Nat) (idxs : List IndexSpec) : Option IndexSpec :=
  findByNatKey IndexSpec.name name idxs

/-- Unfiltered index diff body for a single table. -/
def indexDiffBase (tableName : Nat) (fromIdxs toIdxs : List IndexSpec) :
    List ModelSqliteDelta :=
  let missing :=
    (fromIdxs.filter (fun i => !hasIndexName i.name toIdxs)).map
      (fun i => { deltaClass := .missing, target := .index tableName i.name })
  let added :=
    (toIdxs.filter (fun i => !hasIndexName i.name fromIdxs)).map
      (fun i => { deltaClass := .added, target := .index tableName i.name })
  let changed :=
    (fromIdxs.filter (fun i =>
      match findIndexByName i.name toIdxs with
      | none => false
      | some candidate => decide (candidate ≠ i))).map
      (fun i => { deltaClass := .changed, target := .index tableName i.name })
  missing ++ added ++ changed

/-- Diff index lists of a table, with a non-empty fallback for non-canonical
ordering or duplicate differences. -/
def diffIndexes (tableName : Nat) (fromIdxs toIdxs : List IndexSpec) :
    List ModelSqliteDelta :=
  if fromIdxs = toIdxs then []
  else
    let base := indexDiffBase tableName fromIdxs toIdxs
    if base.isEmpty then [{ deltaClass := .changed, target := .index tableName 0 }]
    else base

/-- Diff two tables sharing the same `name`. -/
def diffTablePair (fromT toT : TableSpec) : List ModelSqliteDelta :=
  let tableFlags :=
    if fromT.withoutRowid != toT.withoutRowid || fromT.strict != toT.strict then
      [{ deltaClass := .changed, target := .table fromT.name }]
    else []
  tableFlags ++
    diffColumns fromT.name fromT.columns toT.columns ++
    diffForeignKeys fromT.name fromT.foreignKeys toT.foreignKeys ++
    diffIndexes fromT.name fromT.indexes toT.indexes

/-- Whether a table `name` appears in a table list. -/
def hasTableName (name : Nat) (tables : List TableSpec) : Bool :=
  hasNatKey TableSpec.name name tables

/-- First table matching `name`. -/
def findTableByName (name : Nat) (tables : List TableSpec) : Option TableSpec :=
  findByNatKey TableSpec.name name tables

/-- Unfiltered table-list diff body: missing tables, added tables, and
per-table structural deltas for shared table names. -/
def tableDiffBase (fromTables toTables : List TableSpec) : List ModelSqliteDelta :=
  let missing :=
    (fromTables.filter (fun t => !hasTableName t.name toTables)).map
      (fun t => { deltaClass := .missing, target := .table t.name })
  let added :=
    (toTables.filter (fun t => !hasTableName t.name fromTables)).map
      (fun t => { deltaClass := .added, target := .table t.name })
  let shared :=
    fromTables.flatMap fun fromT =>
      match findTableByName fromT.name toTables with
      | none => []
      | some toT => diffTablePair fromT toT
  missing ++ added ++ shared

/-- Diff table lists deterministically, with a non-empty fallback when lists
differ only by non-canonical order or duplicates. -/
def diffTables (fromTables toTables : List TableSpec) : List ModelSqliteDelta :=
  if fromTables = toTables then []
  else
    let base := tableDiffBase fromTables toTables
    if base.isEmpty then [{ deltaClass := .changed, target := .table 0 }]
    else base

/-- Diff optional migration ledger specifications. -/
def diffLedger (fromLedger toLedger : Option MigrationLedgerSpec) : List ModelSqliteDelta :=
  if fromLedger = toLedger then []
  else
    let cls : DeltaClass := match fromLedger, toLedger with
      | none, some _ => .added | some _, none => .missing | _, _ => .changed
    [{ deltaClass := cls, target := .migrationLedger }]

/-- Diff optional runtime PRAGMA specifications. -/
def diffPragmas (fromPragmas toPragmas : Option PragmaSpec) : List ModelSqliteDelta :=
  if fromPragmas = toPragmas then []
  else
    let cls : DeltaClass := match fromPragmas, toPragmas with
      | none, some _ => .added | some _, none => .missing | _, _ => .changed
    [{ deltaClass := cls, target := .pragma }]

/-- Diff two SQLite contract fingerprints deterministically into classified
`ModelSqliteDelta` entries. -/
def modelDiffSqliteFingerprints (fromFp toFp : SqliteContractSpec) : List ModelSqliteDelta :=
  diffTables fromFp.tables toFp.tables ++
    diffLedger fromFp.ledger toFp.ledger ++
    diffPragmas fromFp.pragmas toFp.pragmas

/-! ## PRAGMA validation and migration ledger comparison -/

/-- Validate observed SQLite runtime PRAGMAs against a `PragmaSpec`:
requires exact `journalMode` match (e.g. exact WAL),
`synchronousRank observed ≥ synchronousRank required`,
`foreignKeysOn` enabled when required, and `busyTimeoutMs ≥ busyTimeoutMinMs`. -/
def modelValidatePragmas (required : PragmaSpec) (observed : ObservedPragmas) :
    List PragmaViolation :=
  (if observed.journalMode != required.journalMode then [.journalModeMismatch] else []) ++
  (if synchronousRank observed.synchronous < synchronousRank required.synchronous then [.synchronousTooLow] else []) ++
  (if required.foreignKeysOn && !observed.foreignKeysOn then [.foreignKeysDisabled] else []) ++
  (if observed.busyTimeoutMs < required.busyTimeoutMinMs then [.busyTimeoutTooLow] else [])

/-- Whether `xs` is a prefix of `ys`. -/
def isNatListPrefix : List Nat → List Nat → Bool
  | [], _ => true
  | _ :: _, [] => false
  | x :: xs, y :: ys => decide (x = y) && isNatListPrefix xs ys

/-- Compare an observed migration ledger against an expected ledger under
`exact` or `prefixMatch` version matching. -/
def modelCompareLedger (mode : LedgerMatchMode)
    (expected actual : MigrationLedgerSpec) : List LedgerViolation :=
  let versionsOk := match mode with
    | .exact => decide (expected.versions = actual.versions)
    | .prefixMatch => isNatListPrefix expected.versions actual.versions
  (if expected.tableName != actual.tableName then [.tableNameMismatch] else []) ++
  (if expected.versionCol != actual.versionCol then [.versionColMismatch] else []) ++
  (if expected.appliedAtCol != actual.appliedAtCol then [.appliedAtColMismatch] else []) ++
  (if !versionsOk then [.versionHistoryMismatch] else [])

/-! ## SQLite port-gate decision -/

/-- Whether a single SQLite delta is allowed under the active relaxation flags. -/
def sqliteDeltaAllowed (flags : Flags) (delta : ModelSqliteDelta) : Bool :=
  (classifyDelta flags delta.deltaClass).allowed

/-- Whether every SQLite delta is allowed under the active relaxation flags. -/
def sqliteDeltasAllowed (flags : Flags) (deltas : List ModelSqliteDelta) : Bool :=
  deltas.all (fun d => sqliteDeltaAllowed flags d)

/-- Whether structural SQLite drift fails under `flags`. -/
def sqliteDriftFails (flags : Flags) (fromFp toFp : SqliteContractSpec) : Bool :=
  !(sqliteDeltasAllowed flags (modelDiffSqliteFingerprints fromFp toFp))

/-- Required evidence elements not present in `evidence.covered`. -/
def sqliteUncovered (evidence : SqlitePortEvidence) : List Nat :=
  evidence.required.filter (fun element => !evidence.covered.contains element)

/-- Whether SQLite evidence is absent or fails to support the contract. -/
def sqliteEvidenceGap : Option SqlitePortEvidence → Bool
  | none => true
  | some ev => !(sqliteUncovered ev).isEmpty || !ev.stale.isEmpty

/-- Whether optional live-database PRAGMA, migration-ledger, or integrity
checks report runtime drift against `expected`. -/
def sqliteRuntimeDrift (expected : SqliteContractSpec)
    (runtime : Option SqliteRuntimeCheck) : Bool :=
  match runtime with
  | none => false
  | some check =>
    let integrityFailed := !check.integrityOk
    let pragmaFailed :=
      match expected.pragmas, check.observedPragmas with
      | some req, some obs => !(modelValidatePragmas req obs).isEmpty
      | some _, none => true
      | none, _ => false
    let ledgerFailed :=
      match expected.ledger, check.observedLedger with
      | some exp, some obs => !(modelCompareLedger check.ledgerMode exp obs).isEmpty
      | some _, none => true
      | none, _ => false
    integrityFailed || pragmaFailed || ledgerFailed

/-- Evaluate the SQLite port gate under `flags`, enforcing failure precedence
`skew (5) > missing evidence (4) > structural/pragma/ledger/integrity drift (3) > pass (0)`. -/
def modelSqlitePortGate (flags : Flags)
    (fromFp toFp : SqliteContractSpec)
    (evidence : Option SqlitePortEvidence)
    (runtime : Option SqliteRuntimeCheck) : GateDecision :=
  let skewFailed := skewFails flags fromFp.version toFp.version
  let evidenceFailed := evidenceMissingFails (sqliteEvidenceGap evidence) flags.skipEvidence
  let driftFailed := sqliteDriftFails flags fromFp toFp || sqliteRuntimeDrift fromFp runtime
  decideGate skewFailed evidenceFailed driftFailed

/-- Count SQLite deltas of a given `DeltaClass`. -/
def countSqliteClass (deltaClass : DeltaClass) : List ModelSqliteDelta → Nat
  | [] => 0
  | delta :: rest =>
    (if delta.deltaClass = deltaClass then 1 else 0) + countSqliteClass deltaClass rest

/-! ## Private supporting lemmas -/

private theorem lexLt_strictLinearOrder {α β : Type}
    {ltA : α → α → Bool} {ltB : β → β → Bool}
    (hA : StrictLinearOrder ltA) (hB : StrictLinearOrder ltB) :
    StrictLinearOrder (lexLt ltA ltB) where
  irrefl := fun ⟨a, b⟩ => by simp [lexLt, hA.irrefl, hB.irrefl]
  trans := fun ⟨a1, b1⟩ ⟨a2, b2⟩ ⟨a3, b3⟩ h12 h23 => by
    unfold lexLt at h12 h23 ⊢
    dsimp only at h12 h23 ⊢
    cases h1 : ltA a1 a2 with
    | true =>
      cases h2 : ltA a2 a3 with
      | true => simp [hA.trans a1 a2 a3 h1 h2]
      | false =>
        simp only [h2, Bool.false_eq_true, ite_false] at h23
        cases h3 : ltA a3 a2 with
        | true => simp [h3] at h23
        | false =>
          have heq := strictLinearOrder_eq_of_not_lt hA h2 h3
          subst heq
          simp [h1]
    | false =>
      simp only [h1, Bool.false_eq_true, ite_false] at h12
      cases h1' : ltA a2 a1 with
      | true => simp [h1'] at h12
      | false =>
        simp only [h1', Bool.false_eq_true, ite_false] at h12
        have heq := strictLinearOrder_eq_of_not_lt hA h1 h1'
        subst heq
        cases h2 : ltA a1 a3 with
        | true => simp
        | false =>
          simp only [h2, Bool.false_eq_true, ite_false] at h23 ⊢
          cases h3 : ltA a3 a1 with
          | true => simp [h3] at h23
          | false =>
            simp only [h3, Bool.false_eq_true, ite_false] at h23 ⊢
            exact hB.trans b1 b2 b3 h12 h23
  total := fun ⟨a1, b1⟩ ⟨a2, b2⟩ hne => by
    unfold lexLt
    dsimp only
    by_cases ha : a1 = a2
    · subst ha
      have hb : b1 ≠ b2 := fun h => hne (by rw [h])
      rcases hB.total b1 b2 hb with h | h
      · exact Or.inl (by simp [hA.irrefl, h])
      · exact Or.inr (by simp [hA.irrefl, h])
    · rcases hA.total a1 a2 ha with h | h
      · exact Or.inl (by simp [h])
      · exact Or.inr (by simp [h])

private theorem fkActionRank_injective (a b : FkAction)
    (h : fkActionRank a = fkActionRank b) : a = b := by
  cases a <;> cases b <;> simp [fkActionRank] at h ⊢

private theorem fkKey_injective (a b : ForeignKeySpec) (h : fkKey a = fkKey b) : a = b := by
  rcases a with ⟨afc, art, arc, aod, aou⟩
  rcases b with ⟨bfc, brt, brc, bod, bou⟩
  simp only [fkKey, Prod.mk.injEq] at h
  rcases h with ⟨rfl, rfl, rfl, hod, hou⟩
  rw [fkActionRank_injective aod bod hod, fkActionRank_injective aou bou hou]

/-- `fkLt` is a strict linear order on `ForeignKeySpec`. -/
theorem fkLt_strictLinearOrder : StrictLinearOrder fkLt := by
  have hTuple : StrictLinearOrder
      (lexLt natLt (lexLt natListLt (lexLt natListLt (lexLt natLt natLt)))) :=
    lexLt_strictLinearOrder natLt_strictLinearOrder
      (lexLt_strictLinearOrder natListLt_strictLinearOrder
        (lexLt_strictLinearOrder natListLt_strictLinearOrder
          (lexLt_strictLinearOrder natLt_strictLinearOrder natLt_strictLinearOrder)))
  refine {
    irrefl := fun x => hTuple.irrefl (fkKey x)
    trans := fun x y z hxy hyz => hTuple.trans (fkKey x) (fkKey y) (fkKey z) hxy hyz
    total := fun x y hne =>
      hTuple.total (fkKey x) (fkKey y) (fun h => hne (fkKey_injective x y h))
  }

/-! ### Generic `insertByNatKey` / `canonicalByNatKey` lemmas -/

private theorem mem_insertByNatKey_of_mem {α : Type} (key : α → Nat)
    (item x : α) (acc : List α) (hx : x ∈ acc) :
    x ∈ insertByNatKey key item acc := by
  induction acc with
  | nil => cases hx
  | cons head tail ih =>
    unfold insertByNatKey
    split
    · exact List.mem_cons_of_mem item hx
    · split
      · rcases List.mem_cons.mp hx with rfl | htail
        · exact List.mem_cons_self
        · exact List.mem_cons_of_mem head (ih htail)
      · exact hx

private theorem mem_insertByNatKey_imp {α : Type} (key : α → Nat)
    (item x : α) (acc : List α) (hx : x ∈ insertByNatKey key item acc) :
    x = item ∨ x ∈ acc := by
  induction acc with
  | nil => simp [insertByNatKey] at hx; exact Or.inl hx
  | cons head tail ih =>
    unfold insertByNatKey at hx
    split at hx
    · rcases List.mem_cons.mp hx with rfl | hrest
      · exact Or.inl rfl
      · exact Or.inr hrest
    · split at hx
      · rcases List.mem_cons.mp hx with rfl | hrest
        · exact Or.inr List.mem_cons_self
        · rcases ih hrest with rfl | htail
          · exact Or.inl rfl
          · exact Or.inr (List.mem_cons_of_mem head htail)
      · exact Or.inr hx

private theorem mem_insertByNatKey_self {α : Type} (key : α → Nat)
    (item : α) (acc : List α) (hcompat : ∀ y ∈ acc, key y = key item → y = item) :
    item ∈ insertByNatKey key item acc := by
  induction acc with
  | nil => simp [insertByNatKey]
  | cons head tail ih =>
    unfold insertByNatKey
    split
    · exact List.mem_cons_self
    · split
      · exact List.mem_cons_of_mem head
          (ih (fun y hy => hcompat y (List.mem_cons_of_mem head hy)))
      · have hname : key head = key item := by omega
        rw [hcompat head List.mem_cons_self hname]
        exact List.mem_cons_self

private theorem insertByNatKey_sorted {α : Type} (key : α → Nat) (item : α) :
    ∀ acc : List α, StrictlySortedByKey key acc →
      StrictlySortedByKey key (insertByNatKey key item acc) := by
  intro acc
  induction acc with
  | nil => intro _; simp [insertByNatKey, StrictlySortedByKey]
  | cons head tail ih =>
    intro ⟨hhead, htail⟩
    unfold insertByNatKey
    split
    · refine ⟨fun y hy => ?_, hhead, htail⟩
      rcases List.mem_cons.mp hy with rfl | hyTail
      · assumption
      · exact Nat.lt_trans ‹_› (hhead y hyTail)
    · split
      · refine ⟨fun y hy => ?_, ih htail⟩
        rcases mem_insertByNatKey_imp key item y tail hy with rfl | hyTail
        · assumption
        · exact hhead y hyTail
      · exact ⟨hhead, htail⟩

private theorem foldl_insertByNatKey_sorted {α : Type} (key : α → Nat) (norm : α → α) :
    ∀ (xs acc : List α), StrictlySortedByKey key acc →
      StrictlySortedByKey key (xs.foldl (fun a x => insertByNatKey key (norm x) a) acc) := by
  intro xs
  induction xs with
  | nil => intro acc h; exact h
  | cons x rest ih =>
    intro acc h
    simp only [List.foldl_cons]
    exact ih _ (insertByNatKey_sorted key (norm x) acc h)

private theorem foldl_insertByNatKey_all_fixed {α : Type} (key : α → Nat) (norm : α → α)
    (hidem : ∀ x, norm (norm x) = norm x) :
    ∀ (xs acc : List α),
      (∀ t ∈ acc, norm t = t) →
      ∀ t ∈ xs.foldl (fun a u => insertByNatKey key (norm u) a) acc, norm t = t := by
  intro xs
  induction xs with
  | nil => intro acc h t ht; exact h t ht
  | cons x rest ih =>
    intro acc h t ht
    simp only [List.foldl_cons] at ht
    apply ih _ _ t ht
    intro u hu
    rcases mem_insertByNatKey_imp key (norm x) u acc hu with rfl | huAcc
    · exact hidem x
    · exact h u huAcc

private theorem strictlySortedByKey_unique {α : Type} (key : α → Nat) :
    ∀ xs : List α, StrictlySortedByKey key xs → NatKeysUnique key xs := by
  intro xs
  induction xs with
  | nil => intro _ a ha; cases ha
  | cons head tail ih =>
    intro ⟨hhead, htail⟩ a ha b hb hname
    rcases List.mem_cons.mp ha with rfl | haTail
    · rcases List.mem_cons.mp hb with rfl | hbTail
      · rfl
      · have := hhead b hbTail; omega
    · rcases List.mem_cons.mp hb with rfl | hbTail
      · have := hhead a haTail; omega
      · exact ih htail a haTail b hbTail hname

private theorem strictlySortedByKey_eq_of_mem_iff {α : Type} (key : α → Nat) :
    ∀ (xs ys : List α),
      StrictlySortedByKey key xs → StrictlySortedByKey key ys →
      (∀ v, v ∈ xs ↔ v ∈ ys) → xs = ys := by
  intro xs
  induction xs with
  | nil =>
    intro ys _ _ hmem
    cases ys with
    | nil => rfl
    | cons y _ => exact absurd ((hmem y).mpr List.mem_cons_self) (by simp)
  | cons x xs ih =>
    intro ys ⟨hxHead, hxsTail⟩ hys hmem
    cases ys with
    | nil => exact absurd ((hmem x).mp List.mem_cons_self) (by simp)
    | cons y ys =>
      rcases hys with ⟨hyHead, hysTail⟩
      have hxIn : x ∈ y :: ys := (hmem x).mp List.mem_cons_self
      have hyIn : y ∈ x :: xs := (hmem y).mpr List.mem_cons_self
      have hxy : x = y := by
        rcases List.mem_cons.mp hxIn with rfl | hxTail
        · rfl
        · rcases List.mem_cons.mp hyIn with h | hyTail
          · exact h.symm
          · have h1 := hyHead x hxTail; have h2 := hxHead y hyTail; omega
      subst hxy
      have htailMem : ∀ z, z ∈ xs ↔ z ∈ ys := by
        intro z
        have hz := hmem z
        simp only [List.mem_cons] at hz
        constructor
        · intro hzx
          have hne : z ≠ x := fun h => by subst h; have := hxHead z hzx; omega
          rcases hz.mp (Or.inr hzx) with heq | hzy
          · exact absurd heq hne
          · exact hzy
        · intro hzy
          have hne : z ≠ x := fun h => by subst h; have := hyHead z hzy; omega
          rcases hz.mpr (Or.inr hzy) with heq | hzx
          · exact absurd heq hne
          · exact hzx
      rw [ih ys hxsTail hysTail htailMem]

private theorem foldl_insertByNatKey_mem_iff {α : Type} (key : α → Nat) (norm : α → α)
    (hkey : ∀ x, key (norm x) = key x) :
    ∀ (xs acc : List α),
      (∀ y ∈ acc, ∀ x ∈ xs, key y = key x → y = norm x) →
      (∀ a ∈ xs, ∀ b ∈ xs, key a = key b → norm a = norm b) →
      ∀ v, v ∈ xs.foldl (fun a x => insertByNatKey key (norm x) a) acc ↔
        v ∈ acc ∨ ∃ x ∈ xs, norm x = v := by
  intro xs
  induction xs with
  | nil => intro acc _ _ v; simp
  | cons x rest ih =>
    intro acc hcompat hagree v
    simp only [List.foldl_cons]
    have hcompat' :
        ∀ y ∈ insertByNatKey key (norm x) acc,
          ∀ z ∈ rest, key y = key z → y = norm z := by
      intro y hy z hz hk
      rcases mem_insertByNatKey_imp key (norm x) y acc hy with rfl | hyAcc
      · rw [hkey x] at hk
        exact hagree x List.mem_cons_self z (List.mem_cons_of_mem x hz) hk
      · exact hcompat y hyAcc z (List.mem_cons_of_mem x hz) hk
    have hagree' : ∀ a ∈ rest, ∀ b ∈ rest, key a = key b → norm a = norm b :=
      fun a ha b hb => hagree a (List.mem_cons_of_mem x ha) b (List.mem_cons_of_mem x hb)
    rw [ih (insertByNatKey key (norm x) acc) hcompat' hagree' v]
    constructor
    · intro h
      rcases h with hvAcc' | ⟨z, hz, rfl⟩
      · rcases mem_insertByNatKey_imp key (norm x) v acc hvAcc' with rfl | hvAcc
        · exact Or.inr ⟨x, List.mem_cons_self, rfl⟩
        · exact Or.inl hvAcc
      · exact Or.inr ⟨z, List.mem_cons_of_mem x hz, rfl⟩
    · intro h
      rcases h with hvAcc | ⟨z, hz, rfl⟩
      · exact Or.inl (mem_insertByNatKey_of_mem key (norm x) v acc hvAcc)
      · rcases List.mem_cons.mp hz with rfl | hzRest
        · apply Or.inl
          apply mem_insertByNatKey_self
          intro y hy hk
          rw [hkey z] at hk
          exact hcompat y hy z List.mem_cons_self hk
        · exact Or.inr ⟨z, hzRest, rfl⟩

private theorem canonicalByNatKey_idempotent {α : Type} (key : α → Nat) (norm : α → α)
    (hkey : ∀ x, key (norm x) = key x)
    (hidem : ∀ x, norm (norm x) = norm x)
    (xs : List α) :
    canonicalByNatKey key norm (canonicalByNatKey key norm xs) =
      canonicalByNatKey key norm xs := by
  have hsorted : StrictlySortedByKey key (canonicalByNatKey key norm xs) :=
    foldl_insertByNatKey_sorted key norm xs [] trivial
  have hfixed : ∀ t ∈ canonicalByNatKey key norm xs, norm t = t :=
    foldl_insertByNatKey_all_fixed key norm hidem xs [] (by simp)
  have huniq : NatKeysUnique key (canonicalByNatKey key norm xs) :=
    strictlySortedByKey_unique key _ hsorted
  have hagree :
      ∀ a ∈ canonicalByNatKey key norm xs, ∀ b ∈ canonicalByNatKey key norm xs,
        key a = key b → norm a = norm b := by
    intro a ha b hb hk
    rw [hfixed a ha, hfixed b hb]
    exact huniq a ha b hb hk
  apply strictlySortedByKey_eq_of_mem_iff key
  · exact foldl_insertByNatKey_sorted key norm _ [] trivial
  · exact hsorted
  · intro v
    change v ∈ (canonicalByNatKey key norm xs).foldl (fun a x => insertByNatKey key (norm x) a) [] ↔
      v ∈ canonicalByNatKey key norm xs
    rw [foldl_insertByNatKey_mem_iff key norm hkey _ [] (by simp) hagree v]
    simp only [List.not_mem_nil, false_or]
    constructor
    · rintro ⟨t, ht, rfl⟩
      rw [hfixed t ht]
      exact ht
    · intro hv
      exact ⟨v, hv, hfixed v hv⟩

private theorem agree_of_keys_nodup {α : Type} (key : α → Nat) (norm : α → α) :
    ∀ xs : List α, (xs.map key).Nodup →
      ∀ a ∈ xs, ∀ b ∈ xs, key a = key b → norm a = norm b := by
  intro xs
  induction xs with
  | nil => intro _ a ha; cases ha
  | cons head tail ih =>
    intro hnodup a ha b hb hk
    rw [List.map_cons, List.nodup_cons] at hnodup
    rcases hnodup with ⟨hnotMem, htailNodup⟩
    rcases List.mem_cons.mp ha with rfl | haTail
    · rcases List.mem_cons.mp hb with rfl | hbTail
      · rfl
      · exact absurd (List.mem_map.mpr ⟨b, hbTail, hk.symm⟩) hnotMem
    · rcases List.mem_cons.mp hb with rfl | hbTail
      · exact absurd (List.mem_map.mpr ⟨a, haTail, hk⟩) hnotMem
      · exact ih htailNodup a haTail b hbTail hk

private theorem canonicalByNatKey_perm_eq {α : Type} (key : α → Nat) (norm : α → α)
    (hkey : ∀ x, key (norm x) = key x)
    (xs ys : List α) (hperm : List.Perm xs ys) (hnodup : (xs.map key).Nodup) :
    canonicalByNatKey key norm xs = canonicalByNatKey key norm ys := by
  have hagreeX := agree_of_keys_nodup key norm xs hnodup
  have hagreeY : ∀ a ∈ ys, ∀ b ∈ ys, key a = key b → norm a = norm b :=
    fun a ha b hb => hagreeX a (hperm.mem_iff.mpr ha) b (hperm.mem_iff.mpr hb)
  apply strictlySortedByKey_eq_of_mem_iff key
  · exact foldl_insertByNatKey_sorted key norm xs [] trivial
  · exact foldl_insertByNatKey_sorted key norm ys [] trivial
  · intro v
    unfold canonicalByNatKey
    rw [foldl_insertByNatKey_mem_iff key norm hkey xs [] (by simp) hagreeX v,
      foldl_insertByNatKey_mem_iff key norm hkey ys [] (by simp) hagreeY v]
    simp only [List.not_mem_nil, false_or]
    constructor
    · rintro ⟨t, ht, rfl⟩; exact ⟨t, hperm.mem_iff.mp ht, rfl⟩
    · rintro ⟨t, ht, rfl⟩; exact ⟨t, hperm.mem_iff.mpr ht, rfl⟩

private theorem canonicalForeignKeys_idempotent (fks : List ForeignKeySpec) :
    canonicalForeignKeys (canonicalForeignKeys fks) = canonicalForeignKeys fks := by
  apply sortUniqueByOrder_eq_of_mem_iff fkLt_strictLinearOrder
  intro fk
  exact mem_sortUniqueByOrder_iff fkLt_strictLinearOrder fk fks

private theorem canonicalTable_idempotent (t : TableSpec) :
    canonicalTable (canonicalTable t) = canonicalTable t := by
  unfold canonicalTable canonicalColumns canonicalIndexes
  simp only [canonicalByNatKey_idempotent ColumnSpec.name id (fun _ => rfl) (fun _ => rfl),
    canonicalByNatKey_idempotent IndexSpec.name id (fun _ => rfl) (fun _ => rfl),
    canonicalForeignKeys_idempotent]

/-! ### Diff, ledger, and port-gate helper lemmas -/

private theorem hasNatKey_true_iff {α : Type} (key : α → Nat) (target : Nat) (xs : List α) :
    hasNatKey key target xs = true ↔ ∃ x ∈ xs, key x = target := by
  induction xs with
  | nil => simp [hasNatKey]
  | cons x rest ih =>
    unfold hasNatKey
    by_cases h : key x = target <;> simp [h, ih]

private theorem findByNatKey_spec {α : Type} (key : α → Nat) (target : Nat) (xs : List α)
    (x : α) (h : findByNatKey key target xs = some x) : x ∈ xs ∧ key x = target := by
  induction xs with
  | nil => simp [findByNatKey] at h
  | cons head tail ih =>
    unfold findByNatKey at h
    by_cases hp : key head = target
    · simp only [hp, ite_true, Option.some.injEq] at h
      subst h
      exact ⟨List.mem_cons_self, hp⟩
    · simp only [hp, ite_false] at h
      rcases ih h with ⟨hmem, hk⟩
      exact ⟨List.mem_cons_of_mem head hmem, hk⟩

private theorem list_isEmpty_false_of_mem {α : Type} {x : α} {xs : List α} (h : x ∈ xs) :
    xs.isEmpty = false := by
  cases xs with
  | nil => cases h
  | cons _ _ => rfl

private theorem diffTables_ne_nil (fromTables toTables : List TableSpec)
    (hne : fromTables ≠ toTables) :
    diffTables fromTables toTables ≠ [] := by
  unfold diffTables
  simp only [hne, ite_false]
  cases hb : (tableDiffBase fromTables toTables).isEmpty with
  | true => simp
  | false =>
    simp only [Bool.false_eq_true, ite_false]
    intro hnil
    rw [hnil] at hb
    simp at hb

private theorem diffTables_eq_nil_iff (fromTables toTables : List TableSpec) :
    diffTables fromTables toTables = [] ↔ fromTables = toTables := by
  by_cases h : fromTables = toTables
  · simp [diffTables, h]
  · constructor
    · intro hnil; exact absurd hnil (diffTables_ne_nil fromTables toTables h)
    · intro heq; exact absurd heq h

private theorem diffLedger_eq_nil_iff (fromLedger toLedger : Option MigrationLedgerSpec) :
    diffLedger fromLedger toLedger = [] ↔ fromLedger = toLedger := by
  unfold diffLedger
  by_cases h : fromLedger = toLedger <;> simp [h]

private theorem diffPragmas_eq_nil_iff (fromPragmas toPragmas : Option PragmaSpec) :
    diffPragmas fromPragmas toPragmas = [] ↔ fromPragmas = toPragmas := by
  unfold diffPragmas
  by_cases h : fromPragmas = toPragmas <;> simp [h]

private theorem isNatListPrefix_refl (xs : List Nat) : isNatListPrefix xs xs = true := by
  induction xs with
  | nil => rfl
  | cons x rest ih => simp [isNatListPrefix, ih]

private theorem isNatListPrefix_append_right (xs ys : List Nat) :
    ∀ zs : List Nat, isNatListPrefix xs ys = true → isNatListPrefix xs (ys ++ zs) = true := by
  induction xs generalizing ys with
  | nil => intro _ _; rfl
  | cons x xs ih =>
    intro zs h
    cases ys with
    | nil => simp [isNatListPrefix] at h
    | cons y ys =>
      simp only [isNatListPrefix, Bool.and_eq_true, decide_eq_true_eq] at h
      simp only [List.cons_append, isNatListPrefix, Bool.and_eq_true, decide_eq_true_eq]
      exact ⟨h.1, ih ys zs h.2⟩

private theorem sqliteDeltasAllowed_zeroFlags (deltas : List ModelSqliteDelta) :
    sqliteDeltasAllowed zeroFlags deltas = deltas.isEmpty := by
  cases deltas with
  | nil => rfl
  | cons delta rest =>
    rcases delta with ⟨deltaClass, target⟩
    cases deltaClass <;>
      simp [sqliteDeltasAllowed, sqliteDeltaAllowed, classifyDelta, zeroFlags]

private theorem sqliteEvidenceGap_eq_false_iff (evidence : Option SqlitePortEvidence) :
    sqliteEvidenceGap evidence = false ↔
      ∃ ev, evidence = some ev ∧
        (∀ element ∈ ev.required, element ∈ ev.covered) ∧
        ev.stale = [] := by
  cases evidence with
  | none => simp [sqliteEvidenceGap]
  | some ev => simp [sqliteEvidenceGap, sqliteUncovered, List.filter_eq_nil_iff]

private theorem decideGate_passed_iff (skewFailed evidenceFailed driftFailed : Bool) :
    (decideGate skewFailed evidenceFailed driftFailed).passed = true ↔
      skewFailed = false ∧ evidenceFailed = false ∧ driftFailed = false := by
  unfold decideGate decideFailure exitCodeFor
  cases skewFailed <;> cases evidenceFailed <;> cases driftFailed <;> simp

/-! ## Public theorems: fingerprinting -/

/-- Canonical SQLite fingerprints always have strictly sorted table names. -/
theorem sqlite_fingerprint_tables_sorted (spec : SqliteContractSpec) :
    StrictlySortedByKey (·.name) (modelSqliteFingerprint spec).tables :=
  foldl_insertByNatKey_sorted (·.name) canonicalTable spec.tables [] trivial

/-- Canonical SQLite fingerprints always have unique table names. -/
theorem sqlite_fingerprint_tables_unique (spec : SqliteContractSpec) :
    NatKeysUnique TableSpec.name (modelSqliteFingerprint spec).tables :=
  strictlySortedByKey_unique TableSpec.name _ (sqlite_fingerprint_tables_sorted spec)

/-- Determinism: the same SQLite contract spec always yields the same
fingerprint. -/
theorem sqlite_fingerprint_deterministic (spec : SqliteContractSpec) :
    modelSqliteFingerprint spec = modelSqliteFingerprint spec :=
  rfl

/-- Idempotence: fingerprinting an already fingerprinted SQLite contract spec
is a no-op. -/
theorem sqlite_fingerprint_idempotent (spec : SqliteContractSpec) :
    modelSqliteFingerprint (modelSqliteFingerprint spec) =
      modelSqliteFingerprint spec := by
  unfold modelSqliteFingerprint canonicalTables
  simp only [SqliteContractSpec.mk.injEq, true_and, and_true]
  exact canonicalByNatKey_idempotent (·.name) canonicalTable
    (fun _ => rfl) canonicalTable_idempotent spec.tables

/-- Table permutation invariance: permuting a duplicate-free table list (with
equal version, ledger, and pragmas) leaves `modelSqliteFingerprint` unchanged. -/
theorem tables_perm_invariant (fromSpec toSpec : SqliteContractSpec)
    (hver : fromSpec.version = toSpec.version)
    (htables : List.Perm fromSpec.tables toSpec.tables)
    (hnodup : (fromSpec.tables.map TableSpec.name).Nodup)
    (hledger : fromSpec.ledger = toSpec.ledger)
    (hpragmas : fromSpec.pragmas = toSpec.pragmas) :
    modelSqliteFingerprint fromSpec = modelSqliteFingerprint toSpec := by
  unfold modelSqliteFingerprint canonicalTables
  rw [hver, hledger, hpragmas,
    canonicalByNatKey_perm_eq TableSpec.name canonicalTable (fun _ => rfl)
      fromSpec.tables toSpec.tables htables hnodup]

/-- Column permutation invariance: permuting a table's duplicate-free column
list leaves its canonical table representation unchanged. -/
theorem columns_perm_invariant (t : TableSpec) (cols' : List ColumnSpec)
    (hperm : List.Perm t.columns cols')
    (hnodup : (t.columns.map ColumnSpec.name).Nodup) :
    canonicalTable { t with columns := cols' } = canonicalTable t := by
  unfold canonicalTable canonicalColumns
  simp only [TableSpec.mk.injEq, true_and, and_true]
  exact (canonicalByNatKey_perm_eq ColumnSpec.name id (fun _ => rfl)
    t.columns cols' hperm hnodup).symm

/-- Foreign-key permutation invariance: permuting a table's foreign keys always
leaves its canonical table representation unchanged. -/
theorem foreign_keys_perm_invariant (t : TableSpec)
    (fks' : List ForeignKeySpec) (hperm : List.Perm t.foreignKeys fks') :
    canonicalTable { t with foreignKeys := fks' } = canonicalTable t := by
  unfold canonicalTable canonicalForeignKeys
  simp only [TableSpec.mk.injEq, true_and, and_true]
  exact (sortUniqueByOrder_eq_of_perm fkLt_strictLinearOrder hperm).symm

/-- Index permutation invariance: permuting a table's duplicate-free index list
leaves its canonical table representation unchanged. -/
theorem indexes_perm_invariant (t : TableSpec) (idxs' : List IndexSpec)
    (hperm : List.Perm t.indexes idxs')
    (hnodup : (t.indexes.map IndexSpec.name).Nodup) :
    canonicalTable { t with indexes := idxs' } = canonicalTable t := by
  unfold canonicalTable canonicalIndexes
  simp only [TableSpec.mk.injEq, true_and, and_true]
  exact (canonicalByNatKey_perm_eq IndexSpec.name id (fun _ => rfl)
    t.indexes idxs' hperm hnodup).symm

/-! ## Public theorems: structural diffing -/

/-- Diff reflexivity: diffing any SQLite fingerprint against itself yields `[]`. -/
theorem sqlite_diff_refl (fp : SqliteContractSpec) :
    modelDiffSqliteFingerprints fp fp = [] := by
  simp [modelDiffSqliteFingerprints, diffTables, diffLedger, diffPragmas]

/-- Diff soundness (structural): structural diff is empty iff tables, migration
ledger, and pragmas are all equal. -/
theorem sqlite_diff_nil_iff_structural_eq (fromFp toFp : SqliteContractSpec) :
    modelDiffSqliteFingerprints fromFp toFp = [] ↔
      fromFp.tables = toFp.tables ∧
      fromFp.ledger = toFp.ledger ∧
      fromFp.pragmas = toFp.pragmas := by
  unfold modelDiffSqliteFingerprints
  rw [List.append_eq_nil_iff, List.append_eq_nil_iff,
    diffTables_eq_nil_iff, diffLedger_eq_nil_iff, diffPragmas_eq_nil_iff, and_assoc]

/-- Diff soundness (full): when versions agree, structural diff is empty iff
the two fingerprints are identical. -/
theorem sqlite_diff_nil_iff_eq (fromFp toFp : SqliteContractSpec)
    (hver : fromFp.version = toFp.version) :
    modelDiffSqliteFingerprints fromFp toFp = [] ↔ fromFp = toFp := by
  rw [sqlite_diff_nil_iff_structural_eq]
  rcases fromFp with ⟨fv, ft, fl, fp⟩
  rcases toFp with ⟨tv, tt, tl, tp⟩
  simp only [SqliteContractSpec.mk.injEq] at hver ⊢
  simp [hver]

/-- A dropped table surfaces as a `.missing` delta targeting `.table t.name`. -/
theorem sqlite_dropped_table_detected (fromFp toFp : SqliteContractSpec) (t : TableSpec)
    (hmem : t ∈ fromFp.tables)
    (habsent : hasTableName t.name toFp.tables = false) :
    { deltaClass := .missing, target := .table t.name } ∈
      modelDiffSqliteFingerprints fromFp toFp := by
  have hne : fromFp.tables ≠ toFp.tables := by
    intro heq
    have htrue : hasTableName t.name toFp.tables = true :=
      (hasNatKey_true_iff TableSpec.name t.name toFp.tables).mpr ⟨t, heq ▸ hmem, rfl⟩
    rw [habsent] at htrue
    cases htrue
  have hbaseMem : { deltaClass := .missing, target := .table t.name } ∈
      tableDiffBase fromFp.tables toFp.tables := by
    unfold tableDiffBase
    simp only [List.mem_append]
    exact Or.inl (Or.inl (List.mem_map.mpr ⟨t, List.mem_filter.mpr ⟨hmem, by simp [habsent]⟩, rfl⟩))
  unfold modelDiffSqliteFingerprints diffTables
  simp only [hne, ite_false, list_isEmpty_false_of_mem hbaseMem, Bool.false_eq_true, List.mem_append]
  exact Or.inl (Or.inl hbaseMem)

/-- A newly added table surfaces as an `.added` delta targeting `.table t.name`. -/
theorem sqlite_added_table_detected (fromFp toFp : SqliteContractSpec) (t : TableSpec)
    (hmem : t ∈ toFp.tables)
    (habsent : hasTableName t.name fromFp.tables = false) :
    { deltaClass := .added, target := .table t.name } ∈
      modelDiffSqliteFingerprints fromFp toFp := by
  have hne : fromFp.tables ≠ toFp.tables := by
    intro heq
    have htrue : hasTableName t.name fromFp.tables = true :=
      (hasNatKey_true_iff TableSpec.name t.name fromFp.tables).mpr ⟨t, heq.symm ▸ hmem, rfl⟩
    rw [habsent] at htrue
    cases htrue
  have hbaseMem : { deltaClass := .added, target := .table t.name } ∈
      tableDiffBase fromFp.tables toFp.tables := by
    unfold tableDiffBase
    simp only [List.mem_append]
    exact Or.inl (Or.inr (List.mem_map.mpr ⟨t, List.mem_filter.mpr ⟨hmem, by simp [habsent]⟩, rfl⟩))
  unfold modelDiffSqliteFingerprints diffTables
  simp only [hne, ite_false, list_isEmpty_false_of_mem hbaseMem, Bool.false_eq_true, List.mem_append]
  exact Or.inl (Or.inl hbaseMem)

/-- Any structural modification to an existing column inside a shared table
surfaces as a `.changed` delta targeting `.column fromT.name fromCol.name`. -/
theorem sqlite_column_change_detected (fromFp toFp : SqliteContractSpec)
    (fromT toT : TableSpec) (fromCol toCol : ColumnSpec)
    (htUnique : NatKeysUnique TableSpec.name fromFp.tables)
    (hcUnique : NatKeysUnique ColumnSpec.name fromT.columns)
    (htMem : fromT ∈ fromFp.tables)
    (htFind : findTableByName fromT.name toFp.tables = some toT)
    (hcMem : fromCol ∈ fromT.columns)
    (hcFind : findColumnByName fromCol.name toT.columns = some toCol)
    (hdiff : toCol ≠ fromCol) :
    { deltaClass := .changed, target := .column fromT.name fromCol.name } ∈
      modelDiffSqliteFingerprints fromFp toFp := by
  have hcolBaseMem : { deltaClass := .changed, target := .column fromT.name fromCol.name } ∈
      columnDiffBase fromT.name fromT.columns toT.columns := by
    unfold columnDiffBase
    simp only [List.mem_append]
    exact Or.inr (List.mem_map.mpr ⟨fromCol, List.mem_filter.mpr ⟨hcMem, by simp [hcFind, hdiff]⟩, rfl⟩)
  have hcolsNe : fromT.columns ≠ toT.columns := by
    intro heq
    rw [← heq] at hcFind
    rcases findByNatKey_spec ColumnSpec.name fromCol.name fromT.columns toCol hcFind with ⟨hmem, hname⟩
    exact hdiff (hcUnique toCol hmem fromCol hcMem hname)
  have hpairMem : { deltaClass := .changed, target := .column fromT.name fromCol.name } ∈
      diffTablePair fromT toT := by
    unfold diffTablePair diffColumns
    simp only [hcolsNe, ite_false, list_isEmpty_false_of_mem hcolBaseMem, Bool.false_eq_true, List.mem_append]
    exact Or.inl (Or.inl (Or.inr hcolBaseMem))
  have hbaseMem : { deltaClass := .changed, target := .column fromT.name fromCol.name } ∈
      tableDiffBase fromFp.tables toFp.tables := by
    unfold tableDiffBase
    simp only [List.mem_append]
    exact Or.inr (List.mem_flatMap.mpr ⟨fromT, htMem, by simp [htFind, hpairMem]⟩)
  have htablesNe : fromFp.tables ≠ toFp.tables := by
    intro heq
    rw [← heq] at htFind
    rcases findByNatKey_spec TableSpec.name fromT.name fromFp.tables toT htFind with ⟨htoMem, htoName⟩
    have hteq : toT = fromT := htUnique toT htoMem fromT htMem htoName
    exact hcolsNe (by rw [hteq])
  unfold modelDiffSqliteFingerprints diffTables
  simp only [htablesNe, ite_false, list_isEmpty_false_of_mem hbaseMem, Bool.false_eq_true, List.mem_append]
  exact Or.inl (Or.inl hbaseMem)

/-- Any structural modification to an existing index inside a shared table
surfaces as a `.changed` delta targeting `.index fromT.name fromIdx.name`. -/
theorem sqlite_index_change_detected (fromFp toFp : SqliteContractSpec)
    (fromT toT : TableSpec) (fromIdx toIdx : IndexSpec)
    (htUnique : NatKeysUnique TableSpec.name fromFp.tables)
    (hiUnique : NatKeysUnique IndexSpec.name fromT.indexes)
    (htMem : fromT ∈ fromFp.tables)
    (htFind : findTableByName fromT.name toFp.tables = some toT)
    (hiMem : fromIdx ∈ fromT.indexes)
    (hiFind : findIndexByName fromIdx.name toT.indexes = some toIdx)
    (hdiff : toIdx ≠ fromIdx) :
    { deltaClass := .changed, target := .index fromT.name fromIdx.name } ∈
      modelDiffSqliteFingerprints fromFp toFp := by
  have hidxBaseMem : { deltaClass := .changed, target := .index fromT.name fromIdx.name } ∈
      indexDiffBase fromT.name fromT.indexes toT.indexes := by
    unfold indexDiffBase
    simp only [List.mem_append]
    exact Or.inr (List.mem_map.mpr ⟨fromIdx, List.mem_filter.mpr ⟨hiMem, by simp [hiFind, hdiff]⟩, rfl⟩)
  have hidxsNe : fromT.indexes ≠ toT.indexes := by
    intro heq
    rw [← heq] at hiFind
    rcases findByNatKey_spec IndexSpec.name fromIdx.name fromT.indexes toIdx hiFind with ⟨hmem, hname⟩
    exact hdiff (hiUnique toIdx hmem fromIdx hiMem hname)
  have hpairMem : { deltaClass := .changed, target := .index fromT.name fromIdx.name } ∈
      diffTablePair fromT toT := by
    unfold diffTablePair diffIndexes
    simp only [hidxsNe, ite_false, list_isEmpty_false_of_mem hidxBaseMem, Bool.false_eq_true, List.mem_append]
    exact Or.inr hidxBaseMem
  have hbaseMem : { deltaClass := .changed, target := .index fromT.name fromIdx.name } ∈
      tableDiffBase fromFp.tables toFp.tables := by
    unfold tableDiffBase
    simp only [List.mem_append]
    exact Or.inr (List.mem_flatMap.mpr ⟨fromT, htMem, by simp [htFind, hpairMem]⟩)
  have htablesNe : fromFp.tables ≠ toFp.tables := by
    intro heq
    rw [← heq] at htFind
    rcases findByNatKey_spec TableSpec.name fromT.name fromFp.tables toT htFind with ⟨htoMem, htoName⟩
    have hteq : toT = fromT := htUnique toT htoMem fromT htMem htoName
    exact hidxsNe (by rw [hteq])
  unfold modelDiffSqliteFingerprints diffTables
  simp only [htablesNe, ite_false, list_isEmpty_false_of_mem hbaseMem, Bool.false_eq_true, List.mem_append]
  exact Or.inl (Or.inl hbaseMem)

/-- Changing the migration ledger surfaces as a `.migrationLedger` delta. -/
theorem sqlite_ledger_change_detected (fromFp toFp : SqliteContractSpec)
    (l1 l2 : MigrationLedgerSpec)
    (hf : fromFp.ledger = some l1) (ht : toFp.ledger = some l2) (hne : l1 ≠ l2) :
    { deltaClass := .changed, target := .migrationLedger } ∈
      modelDiffSqliteFingerprints fromFp toFp := by
  unfold modelDiffSqliteFingerprints diffLedger
  simp [hf, ht, hne]

/-- Changing the PRAGMA contract surfaces as a `.pragma` delta. -/
theorem sqlite_pragma_change_detected (fromFp toFp : SqliteContractSpec)
    (p1 p2 : PragmaSpec)
    (hf : fromFp.pragmas = some p1) (ht : toFp.pragmas = some p2) (hne : p1 ≠ p2) :
    { deltaClass := .changed, target := .pragma } ∈
      modelDiffSqliteFingerprints fromFp toFp := by
  unfold modelDiffSqliteFingerprints diffPragmas
  simp [hf, ht, hne]

/-! ## Public theorems: PRAGMA validation and threshold monotonicity -/

/-- Meeting the exact required PRAGMA thresholds always passes validation. -/
theorem sqlite_validate_pragmas_self_ok (req : PragmaSpec) :
    modelValidatePragmas req
      { journalMode := req.journalMode,
        synchronous := req.synchronous,
        foreignKeysOn := req.foreignKeysOn,
        busyTimeoutMs := req.busyTimeoutMinMs } = [] := by
  unfold modelValidatePragmas
  cases req.foreignKeysOn <;> simp

/-- When WAL is required, any non-WAL observed `journalMode` is rejected with
`PragmaViolation.journalModeMismatch`. -/
theorem sqlite_validate_pragmas_wal_exact (req : PragmaSpec) (obs : ObservedPragmas)
    (hwal : req.journalMode = .wal) (hne : obs.journalMode ≠ .wal) :
    PragmaViolation.journalModeMismatch ∈ modelValidatePragmas req obs := by
  unfold modelValidatePragmas
  simp [hwal, hne]

/-- Observed threshold monotonicity: raising observed `synchronous` durability,
raising observed `busyTimeoutMs`, and not disabling `foreignKeysOn` (while
keeping `journalMode` identical) preserves PRAGMA compliance. -/
theorem sqlite_pragma_observed_monotone (req : PragmaSpec)
    (obs1 obs2 : ObservedPragmas)
    (hok : modelValidatePragmas req obs1 = [])
    (hjm : obs2.journalMode = obs1.journalMode)
    (hsync : synchronousRank obs1.synchronous ≤ synchronousRank obs2.synchronous)
    (hfk : obs1.foreignKeysOn = true → obs2.foreignKeysOn = true)
    (hbusy : obs1.busyTimeoutMs ≤ obs2.busyTimeoutMs) :
    modelValidatePragmas req obs2 = [] := by
  unfold modelValidatePragmas at hok ⊢
  simp only [List.append_eq_nil_iff, ite_eq_right_iff, List.cons_ne_self,
    imp_false, Bool.not_eq_true, Bool.and_eq_false_iff, Bool.not_eq_false',
    bne_eq_false_iff_eq, Nat.not_lt] at hok ⊢
  rcases hok with ⟨⟨⟨hjm1, hsync1⟩, hfk1⟩, hbusy1⟩
  refine ⟨⟨⟨?_, ?_⟩, ?_⟩, ?_⟩
  · rw [hjm]; exact hjm1
  · omega
  · rcases hfk1 with hreqFalse | hobs1True
    · exact Or.inl hreqFalse
    · exact Or.inr (hfk hobs1True)
  · omega

/-- Required threshold antitonicity: relaxing required `synchronous` durability,
lowering required `busyTimeoutMinMs`, and not adding a `foreignKeysOn`
requirement (with the same `journalMode`) preserves PRAGMA compliance. -/
theorem sqlite_pragma_required_antitone (req1 req2 : PragmaSpec)
    (obs : ObservedPragmas)
    (hok : modelValidatePragmas req2 obs = [])
    (hjm : req1.journalMode = req2.journalMode)
    (hsync : synchronousRank req1.synchronous ≤ synchronousRank req2.synchronous)
    (hfk : req1.foreignKeysOn = true → req2.foreignKeysOn = true)
    (hbusy : req1.busyTimeoutMinMs ≤ req2.busyTimeoutMinMs) :
    modelValidatePragmas req1 obs = [] := by
  unfold modelValidatePragmas at hok ⊢
  simp only [List.append_eq_nil_iff, ite_eq_right_iff, List.cons_ne_self,
    imp_false, Bool.not_eq_true, Bool.and_eq_false_iff, Bool.not_eq_false',
    bne_eq_false_iff_eq, Nat.not_lt] at hok ⊢
  rcases hok with ⟨⟨⟨hjm2, hsync2⟩, hfk2⟩, hbusy2⟩
  refine ⟨⟨⟨?_, ?_⟩, ?_⟩, ?_⟩
  · rw [hjm]; exact hjm2
  · omega
  · cases h1 : req1.foreignKeysOn with
    | false => exact Or.inl rfl
    | true =>
      have h2 : req2.foreignKeysOn = true := hfk h1
      rcases hfk2 with h2f | hobsTrue
      · rw [h2] at h2f; cases h2f
      · exact Or.inr hobsTrue
  · omega

/-! ## Public theorems: migration ledger comparison -/

/-- Ledger reflexivity: comparing any migration ledger against itself yields
no violations under either `.exact` or `.prefixMatch`. -/
theorem sqlite_ledger_compare_refl (mode : LedgerMatchMode)
    (ledger : MigrationLedgerSpec) :
    modelCompareLedger mode ledger ledger = [] := by
  unfold modelCompareLedger
  cases mode <;> simp [isNatListPrefix_refl]

/-- Exact ledger comparison passes iff the expected and actual ledgers are
identical. -/
theorem sqlite_ledger_exact_nil_iff_eq (expected actual : MigrationLedgerSpec) :
    modelCompareLedger .exact expected actual = [] ↔ expected = actual := by
  rcases expected with ⟨et, evc, ea, evs⟩
  rcases actual with ⟨at_, avc, aa, avs⟩
  unfold modelCompareLedger
  simp only [MigrationLedgerSpec.mk.injEq, List.append_eq_nil_iff, ite_eq_right_iff,
    List.cons_ne_self, imp_false, Bool.not_eq_true, bne_eq_false_iff_eq,
    Bool.not_eq_false', decide_eq_true_eq, and_assoc]

/-- Any ledger pair passing `.exact` comparison also passes `.prefixMatch`. -/
theorem sqlite_ledger_exact_implies_prefix (expected actual : MigrationLedgerSpec)
    (h : modelCompareLedger .exact expected actual = []) :
    modelCompareLedger .prefixMatch expected actual = [] := by
  have heq := (sqlite_ledger_exact_nil_iff_eq expected actual).mp h
  subst heq
  exact sqlite_ledger_compare_refl .prefixMatch expected

/-- Under `.prefixMatch`, appending newly applied migration versions to the
actual ledger preserves compatibility. -/
theorem sqlite_ledger_prefix_extension_ok (expected actual : MigrationLedgerSpec)
    (extra : List Nat)
    (h : modelCompareLedger .prefixMatch expected actual = []) :
    modelCompareLedger .prefixMatch expected
      { actual with versions := actual.versions ++ extra } = [] := by
  unfold modelCompareLedger at h ⊢
  simp only [List.append_eq_nil_iff, ite_eq_right_iff, List.cons_ne_self,
    imp_false, Bool.not_eq_true, bne_eq_false_iff_eq, Bool.not_eq_false'] at h ⊢
  rcases h with ⟨⟨⟨ht, hvc⟩, ha⟩, hpref⟩
  exact ⟨⟨⟨ht, hvc⟩, ha⟩, isNatListPrefix_append_right expected.versions actual.versions extra hpref⟩

/-- A mismatched migration ledger table name always produces
`LedgerViolation.tableNameMismatch`. -/
theorem ledger_table_mismatch_detected (mode : LedgerMatchMode)
    (expected actual : MigrationLedgerSpec)
    (hne : expected.tableName ≠ actual.tableName) :
    LedgerViolation.tableNameMismatch ∈ modelCompareLedger mode expected actual := by
  unfold modelCompareLedger
  simp [hne]

/-! ## Public theorems: SQLite port-gate precedence and soundness -/

/-- Conservation: every SQLite delta is classified into exactly one of
`added`, `missing`, or `changed`. -/
theorem sqlite_delta_count_conservation (deltas : List ModelSqliteDelta) :
    deltas.length =
      countSqliteClass .added deltas +
        countSqliteClass .missing deltas +
        countSqliteClass .changed deltas := by
  induction deltas with
  | nil => rfl
  | cons delta rest ih =>
    rcases delta with ⟨deltaClass, target⟩
    cases deltaClass <;> simp [countSqliteClass] at ih ⊢ <;> omega

/-- Precedence 1: version skew always takes priority over missing evidence and
structural/pragma/ledger/integrity drift, producing exit code `5`. -/
theorem sqlite_port_gate_skew_priority (flags : Flags) (fromFp toFp : SqliteContractSpec)
    (evidence : Option SqlitePortEvidence) (runtime : Option SqliteRuntimeCheck)
    (hskew : skewFails flags fromFp.version toFp.version = true) :
    modelSqlitePortGate flags fromFp toFp evidence runtime =
      { failureClass := some .fingerprintSkew, exitCode := 5, passed := false } := by
  unfold modelSqlitePortGate; dsimp only; rw [hskew]; simp [decideGate, decideFailure, exitCodeFor]

/-- Precedence 2: when versions are accepted, missing/stale/uncovered evidence
takes priority over structural/pragma/ledger/integrity drift, producing exit
code `4`. -/
theorem sqlite_port_gate_evidence_priority (flags : Flags) (fromFp toFp : SqliteContractSpec)
    (evidence : Option SqlitePortEvidence) (runtime : Option SqliteRuntimeCheck)
    (hnoSkew : skewFails flags fromFp.version toFp.version = false)
    (hev : evidenceMissingFails (sqliteEvidenceGap evidence) flags.skipEvidence = true) :
    modelSqlitePortGate flags fromFp toFp evidence runtime =
      { failureClass := some .missingEvidence, exitCode := 4, passed := false } := by
  unfold modelSqlitePortGate; dsimp only; rw [hnoSkew, hev]; simp [decideGate, decideFailure, exitCodeFor]

/-- Precedence 3: when versions and evidence pass, any disallowed structural,
PRAGMA, migration-ledger, or integrity drift produces exit code `3`. -/
theorem sqlite_port_gate_drift_exit_code (flags : Flags) (fromFp toFp : SqliteContractSpec)
    (evidence : Option SqlitePortEvidence) (runtime : Option SqliteRuntimeCheck)
    (hnoSkew : skewFails flags fromFp.version toFp.version = false)
    (hnoEv : evidenceMissingFails (sqliteEvidenceGap evidence) flags.skipEvidence = false)
    (hdrift : (sqliteDriftFails flags fromFp toFp || sqliteRuntimeDrift fromFp runtime) = true) :
    modelSqlitePortGate flags fromFp toFp evidence runtime =
      { failureClass := some .structuralDrift, exitCode := 3, passed := false } := by
  unfold modelSqlitePortGate; dsimp only; rw [hnoSkew, hnoEv, hdrift]; simp [decideGate, decideFailure, exitCodeFor]

/-- A failing SQLite `PRAGMA integrity_check` produces exit code `3` whenever
version skew and evidence checks pass. -/
theorem port_gate_integrity_exit_3 (flags : Flags) (fromFp toFp : SqliteContractSpec)
    (evidence : Option SqlitePortEvidence) (check : SqliteRuntimeCheck)
    (hnoSkew : skewFails flags fromFp.version toFp.version = false)
    (hnoEv : evidenceMissingFails (sqliteEvidenceGap evidence) flags.skipEvidence = false)
    (hbad : check.integrityOk = false) :
    modelSqlitePortGate flags fromFp toFp evidence (some check) =
      { failureClass := some .structuralDrift, exitCode := 3, passed := false } := by
  apply sqlite_port_gate_drift_exit_code flags fromFp toFp evidence (some check) hnoSkew hnoEv
  simp [sqliteRuntimeDrift, hbad]

/-- Any PRAGMA violation against the expected contract produces exit code `3`
whenever version skew and evidence checks pass. -/
theorem port_gate_pragma_exit_3 (flags : Flags) (fromFp toFp : SqliteContractSpec)
    (evidence : Option SqlitePortEvidence) (check : SqliteRuntimeCheck)
    (req : PragmaSpec) (obs : ObservedPragmas)
    (hnoSkew : skewFails flags fromFp.version toFp.version = false)
    (hnoEv : evidenceMissingFails (sqliteEvidenceGap evidence) flags.skipEvidence = false)
    (hreq : fromFp.pragmas = some req) (hobs : check.observedPragmas = some obs)
    (hviol : modelValidatePragmas req obs ≠ []) :
    modelSqlitePortGate flags fromFp toFp evidence (some check) =
      { failureClass := some .structuralDrift, exitCode := 3, passed := false } := by
  apply sqlite_port_gate_drift_exit_code flags fromFp toFp evidence (some check) hnoSkew hnoEv
  have hne : (modelValidatePragmas req obs).isEmpty = false := by
    cases hv : modelValidatePragmas req obs with
    | nil => exact absurd hv hviol
    | cons _ _ => rfl
  simp [sqliteRuntimeDrift, hreq, hobs, hne]

/-- Precedence 4 (pass): when no skew, evidence, structural, or runtime failure
occurs, the gate returns exit code `0` and `passed = true`. -/
theorem sqlite_port_gate_pass_exit_0 (flags : Flags) (fromFp toFp : SqliteContractSpec)
    (evidence : Option SqlitePortEvidence) (runtime : Option SqliteRuntimeCheck)
    (hnoSkew : skewFails flags fromFp.version toFp.version = false)
    (hnoEv : evidenceMissingFails (sqliteEvidenceGap evidence) flags.skipEvidence = false)
    (hnoDrift : sqliteDriftFails flags fromFp toFp = false)
    (hnoRt : sqliteRuntimeDrift fromFp runtime = false) :
    modelSqlitePortGate flags fromFp toFp evidence runtime =
      { failureClass := none, exitCode := 0, passed := true } := by
  unfold modelSqlitePortGate; dsimp only; rw [hnoSkew, hnoEv, hnoDrift, hnoRt]
  simp [decideGate, decideFailure, exitCodeFor]

/-- Headline claim (static zero-flag soundness): with no relaxation flags and no
runtime check, the SQLite port gate passes iff the fingerprints are identical
and evidence is present with every required element covered and no stale
citations. -/
theorem sqlite_zero_flag_static_pass_iff (fromFp toFp : SqliteContractSpec)
    (evidence : Option SqlitePortEvidence) :
    (modelSqlitePortGate zeroFlags fromFp toFp evidence none).passed = true ↔
      fromFp = toFp ∧
      ∃ ev, evidence = some ev ∧
        (∀ element ∈ ev.required, element ∈ ev.covered) ∧
        ev.stale = [] := by
  have hskewEq : skewFails zeroFlags fromFp.version toFp.version = false ↔
      fromFp.version = toFp.version := by
    unfold skewFails skewAccepted
    simp [zeroFlags]
  have hevEq : evidenceMissingFails (sqliteEvidenceGap evidence) zeroFlags.skipEvidence = false ↔
      sqliteEvidenceGap evidence = false := by
    simp [evidenceMissingFails, zeroFlags]
  have hdriftEq : sqliteDriftFails zeroFlags fromFp toFp = false ↔
      modelDiffSqliteFingerprints fromFp toFp = [] := by
    unfold sqliteDriftFails
    rw [sqliteDeltasAllowed_zeroFlags]
    by_cases hd : modelDiffSqliteFingerprints fromFp toFp = [] <;> simp [hd]
  unfold modelSqlitePortGate
  rw [decideGate_passed_iff]
  simp only [sqliteRuntimeDrift, Bool.or_false]
  rw [hskewEq, hevEq, sqliteEvidenceGap_eq_false_iff, hdriftEq]
  constructor
  · rintro ⟨hver, hev, hdiff⟩
    exact ⟨(sqlite_diff_nil_iff_eq fromFp toFp hver).mp hdiff, hev⟩
  · rintro ⟨heq, hev⟩
    have hver : fromFp.version = toFp.version := by rw [heq]
    exact ⟨hver, hev, (sqlite_diff_nil_iff_eq fromFp toFp hver).mpr heq⟩

end Nasca.SqliteContract
