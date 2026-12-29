//! Rule-for-rule Rust mirror of `formal/NascaProofs/SqliteContract.lean`.

use crate::core::fingerprint::FingerprintDeltaClass;
use crate::core::port_gate::{
    GateDecision, PortFlags, classify_delta, decide_gate, evidence_missing_fails, skew_fails,
};

/// SQLite column type affinity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelTypeAffinity {
    /// `INTEGER` affinity.
    Integer,
    /// `TEXT` affinity.
    Text,
    /// `REAL` affinity.
    Real,
    /// `BLOB` affinity.
    Blob,
    /// `NUMERIC` affinity.
    Numeric,
}

/// Foreign-key referential action (`ON DELETE` / `ON UPDATE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelFkAction {
    /// `NO ACTION`.
    NoAction,
    /// `RESTRICT`.
    Restrict,
    /// `SET NULL`.
    SetNull,
    /// `SET DEFAULT`.
    SetDefault,
    /// `CASCADE`.
    Cascade,
}

/// Canonical rank for [`ModelFkAction`].
///
/// Mirrors `fkActionRank` in `formal/NascaProofs/SqliteContract.lean`.
#[must_use]
pub const fn model_fk_action_rank(action: ModelFkAction) -> u64 {
    match action {
        ModelFkAction::NoAction => 0,
        ModelFkAction::Restrict => 1,
        ModelFkAction::SetNull => 2,
        ModelFkAction::SetDefault => 3,
        ModelFkAction::Cascade => 4,
    }
}

/// SQLite `PRAGMA journal_mode` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelJournalMode {
    /// `DELETE`.
    Delete,
    /// `TRUNCATE`.
    Truncate,
    /// `PERSIST`.
    Persist,
    /// `MEMORY`.
    Memory,
    /// `WAL`.
    Wal,
    /// `OFF`.
    Off,
}

/// SQLite `PRAGMA synchronous` durability level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelSynchronousMode {
    /// `OFF` (rank 0).
    Off,
    /// `NORMAL` (rank 1).
    Normal,
    /// `FULL` (rank 2).
    Full,
    /// `EXTRA` (rank 3).
    Extra,
}

/// Durability rank for [`ModelSynchronousMode`] (`Off < Normal < Full < Extra`).
///
/// Mirrors `synchronousRank` in `formal/NascaProofs/SqliteContract.lean`.
#[must_use]
pub const fn model_synchronous_rank(mode: ModelSynchronousMode) -> u64 {
    match mode {
        ModelSynchronousMode::Off => 0,
        ModelSynchronousMode::Normal => 1,
        ModelSynchronousMode::Full => 2,
        ModelSynchronousMode::Extra => 3,
    }
}

/// Abstract specification of a single SQLite table column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelColumnSpec {
    /// Opaque column name identity.
    pub name: u64,
    /// Column type affinity.
    pub type_affinity: ModelTypeAffinity,
    /// Whether `NULL` values are permitted.
    pub nullable: bool,
    /// Whether the column participates in the table's primary key.
    pub primary_key: bool,
    /// Whether the column carries a `UNIQUE` constraint.
    pub unique: bool,
    /// Whether the column declares a `DEFAULT` expression.
    pub has_default: bool,
    /// Optional opaque tag identifying the normalized default expression.
    pub default_tag: Option<u64>,
}

/// Abstract specification of a single SQLite foreign key constraint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelForeignKeySpec {
    /// Ordered local referencing columns.
    pub from_cols: Vec<u64>,
    /// Opaque referenced table identity.
    pub ref_table: u64,
    /// Ordered referenced target columns.
    pub ref_cols: Vec<u64>,
    /// `ON DELETE` referential action.
    pub on_delete: ModelFkAction,
    /// `ON UPDATE` referential action.
    pub on_update: ModelFkAction,
}

/// Abstract specification of a single SQLite index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelIndexSpec {
    /// Opaque index name identity.
    pub name: u64,
    /// Opaque owning table identity.
    pub table: u64,
    /// Ordered indexed columns.
    pub cols: Vec<u64>,
    /// Whether the index enforces uniqueness.
    pub is_unique: bool,
    /// Whether the index has a partial `WHERE` filter.
    pub is_partial: bool,
}

/// Abstract specification of a single SQLite table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelTableSpec {
    /// Opaque table name identity.
    pub name: u64,
    /// Table columns.
    pub columns: Vec<ModelColumnSpec>,
    /// Foreign key constraints declared on the table.
    pub foreign_keys: Vec<ModelForeignKeySpec>,
    /// Indexes defined on the table.
    pub indexes: Vec<ModelIndexSpec>,
    /// Whether the table was created with `WITHOUT ROWID`.
    pub without_rowid: bool,
    /// Whether the table was created with `STRICT`.
    pub strict: bool,
}

/// Abstract specification of a schema migration ledger table and applied
/// version history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelMigrationLedgerSpec {
    /// Opaque ledger table name identity.
    pub table_name: u64,
    /// Opaque version column name identity.
    pub version_col: u64,
    /// Optional opaque `applied_at` column name identity.
    pub applied_at_col: Option<u64>,
    /// Ordered applied migration versions.
    pub versions: Vec<u64>,
}

/// Required SQLite runtime PRAGMA contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPragmaSpec {
    /// Required exact `PRAGMA journal_mode`.
    pub journal_mode: ModelJournalMode,
    /// Minimum required `PRAGMA synchronous` durability level.
    pub synchronous: ModelSynchronousMode,
    /// Whether `PRAGMA foreign_keys = ON` is required.
    pub foreign_keys_on: bool,
    /// Minimum required `PRAGMA busy_timeout` in milliseconds.
    pub busy_timeout_min_ms: u64,
}

/// Top-level abstract SQLite schema and migration contract specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSqliteContractSpec {
    /// Fingerprint schema version for skew detection.
    pub version: u64,
    /// Declared tables (canonicalized by [`model_sqlite_fingerprint`]).
    pub tables: Vec<ModelTableSpec>,
    /// Optional migration ledger contract.
    pub ledger: Option<ModelMigrationLedgerSpec>,
    /// Optional runtime PRAGMA contract.
    pub pragmas: Option<ModelPragmaSpec>,
}

/// Canonical SQLite contract fingerprint (same carrier type as
/// [`ModelSqliteContractSpec`], making [`model_sqlite_fingerprint`] idempotent).
pub type ModelSqliteFingerprint = ModelSqliteContractSpec;

/// Target element identified by a SQLite structural delta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSqliteDeltaTarget {
    /// A table by name (or `0` for the non-empty list-diff fallback).
    Table(u64),
    /// A column `(table_name, column_name)` (or `0` for fallback).
    Column(u64, u64),
    /// A foreign key `(table_name, ref_table)` (or `0` for fallback).
    ForeignKey(u64, u64),
    /// An index `(table_name, index_name)` (or `0` for fallback).
    Index(u64, u64),
    /// The migration ledger specification.
    MigrationLedger,
    /// The runtime PRAGMA specification.
    Pragma,
}

/// One classified structural delta between two SQLite fingerprints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSqliteDelta {
    /// Whether the element was added, missing, or changed.
    pub delta_class: FingerprintDeltaClass,
    /// Which structural element changed.
    pub target: ModelSqliteDeltaTarget,
}

/// Observed runtime PRAGMA values probed from a live SQLite database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelObservedPragmas {
    /// Observed `PRAGMA journal_mode`.
    pub journal_mode: ModelJournalMode,
    /// Observed `PRAGMA synchronous`.
    pub synchronous: ModelSynchronousMode,
    /// Observed `PRAGMA foreign_keys` boolean state.
    pub foreign_keys_on: bool,
    /// Observed `PRAGMA busy_timeout` in milliseconds.
    pub busy_timeout_ms: u64,
}

/// Violation reported when observed PRAGMAs fail a [`ModelPragmaSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelPragmaViolation {
    /// Observed `journal_mode` did not exactly match required `journal_mode`.
    JournalModeMismatch,
    /// Observed `synchronous` rank was lower than required.
    SynchronousTooLow,
    /// `foreign_keys` was disabled while required.
    ForeignKeysDisabled,
    /// Observed `busy_timeout` was below `busy_timeout_min_ms`.
    BusyTimeoutTooLow,
}

/// Comparison mode for migration ledger version histories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelLedgerMatchMode {
    /// Applied version list must match identically.
    Exact,
    /// Expected version list must be a prefix of the actual version list.
    PrefixMatch,
}

/// Violation reported when comparing two [`ModelMigrationLedgerSpec`] values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelLedgerViolation {
    /// Ledger table names differ.
    TableNameMismatch,
    /// Ledger version column names differ.
    VersionColMismatch,
    /// Ledger `applied_at` column definitions differ.
    AppliedAtColMismatch,
    /// Applied version histories failed exact/prefix match.
    VersionHistoryMismatch,
}

/// Evidence coverage summary for a SQLite contract port gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSqlitePortEvidence {
    /// Required contract element IDs.
    pub required: Vec<u64>,
    /// Covered contract element IDs.
    pub covered: Vec<u64>,
    /// Stale citation element IDs.
    pub stale: Vec<u64>,
}

/// Optional live-database runtime verification inputs for the port gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSqliteRuntimeCheck {
    /// Observed PRAGMAs from the live SQLite database, if probed.
    pub observed_pragmas: Option<ModelObservedPragmas>,
    /// Observed migration ledger from the live SQLite database, if probed.
    pub observed_ledger: Option<ModelMigrationLedgerSpec>,
    /// Exact or prefix matching mode for the migration ledger.
    pub ledger_mode: ModelLedgerMatchMode,
    /// Whether `PRAGMA integrity_check` returned `ok`.
    pub integrity_ok: bool,
}

fn insert_by_nat_key<T>(acc: &mut Vec<T>, key: impl Fn(&T) -> u64, item: T) {
    let item_key = key(&item);
    let mut index = 0;
    while index < acc.len() {
        let head_key = key(&acc[index]);
        if item_key < head_key {
            acc.insert(index, item);
            return;
        }
        if head_key == item_key {
            // Keep existing (earlier) entry on duplicate key.
            return;
        }
        index += 1;
    }
    acc.push(item);
}

fn canonical_columns(cols: &[ModelColumnSpec]) -> Vec<ModelColumnSpec> {
    let mut acc = Vec::new();
    for col in cols {
        insert_by_nat_key(&mut acc, |c| c.name, col.clone());
    }
    acc
}

fn fk_sort_key(fk: &ModelForeignKeySpec) -> (u64, &[u64], &[u64], u64, u64) {
    (
        fk.ref_table,
        &fk.from_cols,
        &fk.ref_cols,
        model_fk_action_rank(fk.on_delete),
        model_fk_action_rank(fk.on_update),
    )
}

fn canonical_foreign_keys(fks: &[ModelForeignKeySpec]) -> Vec<ModelForeignKeySpec> {
    let mut out = fks.to_vec();
    out.sort_by(|a, b| fk_sort_key(a).cmp(&fk_sort_key(b)));
    out.dedup();
    out
}

fn canonical_indexes(idxs: &[ModelIndexSpec]) -> Vec<ModelIndexSpec> {
    let mut acc = Vec::new();
    for idx in idxs {
        insert_by_nat_key(&mut acc, |i| i.name, idx.clone());
    }
    acc
}

fn canonical_table(table: &ModelTableSpec) -> ModelTableSpec {
    ModelTableSpec {
        name: table.name,
        columns: canonical_columns(&table.columns),
        foreign_keys: canonical_foreign_keys(&table.foreign_keys),
        indexes: canonical_indexes(&table.indexes),
        without_rowid: table.without_rowid,
        strict: table.strict,
    }
}

fn canonical_tables(tables: &[ModelTableSpec]) -> Vec<ModelTableSpec> {
    let mut acc = Vec::new();
    for table in tables {
        insert_by_nat_key(&mut acc, |t| t.name, canonical_table(table));
    }
    acc
}

/// Build the deterministic canonical fingerprint of a SQLite contract spec.
///
/// Mirrors `modelSqliteFingerprint` in `formal/NascaProofs/SqliteContract.lean`.
#[must_use]
pub fn model_sqlite_fingerprint(spec: &ModelSqliteContractSpec) -> ModelSqliteFingerprint {
    ModelSqliteContractSpec {
        version: spec.version,
        tables: canonical_tables(&spec.tables),
        ledger: spec.ledger.clone(),
        pragmas: spec.pragmas.clone(),
    }
}

fn diff_columns(
    table_name: u64,
    from_cols: &[ModelColumnSpec],
    to_cols: &[ModelColumnSpec],
) -> Vec<ModelSqliteDelta> {
    if from_cols == to_cols {
        return Vec::new();
    }
    let mut deltas = Vec::new();
    for col in from_cols {
        if !to_cols.iter().any(|c| c.name == col.name) {
            deltas.push(ModelSqliteDelta {
                delta_class: FingerprintDeltaClass::Missing,
                target: ModelSqliteDeltaTarget::Column(table_name, col.name),
            });
        }
    }
    for col in to_cols {
        if !from_cols.iter().any(|c| c.name == col.name) {
            deltas.push(ModelSqliteDelta {
                delta_class: FingerprintDeltaClass::Added,
                target: ModelSqliteDeltaTarget::Column(table_name, col.name),
            });
        }
    }
    for col in from_cols {
        if let Some(candidate) = to_cols.iter().find(|c| c.name == col.name)
            && candidate != col
        {
            deltas.push(ModelSqliteDelta {
                delta_class: FingerprintDeltaClass::Changed,
                target: ModelSqliteDeltaTarget::Column(table_name, col.name),
            });
        }
    }
    if deltas.is_empty() {
        deltas.push(ModelSqliteDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: ModelSqliteDeltaTarget::Column(table_name, 0),
        });
    }
    deltas
}

fn diff_foreign_keys(
    table_name: u64,
    from_fks: &[ModelForeignKeySpec],
    to_fks: &[ModelForeignKeySpec],
) -> Vec<ModelSqliteDelta> {
    if from_fks == to_fks {
        return Vec::new();
    }
    let mut deltas = Vec::new();
    for fk in from_fks {
        if !to_fks.contains(fk) {
            deltas.push(ModelSqliteDelta {
                delta_class: FingerprintDeltaClass::Missing,
                target: ModelSqliteDeltaTarget::ForeignKey(table_name, fk.ref_table),
            });
        }
    }
    for fk in to_fks {
        if !from_fks.contains(fk) {
            deltas.push(ModelSqliteDelta {
                delta_class: FingerprintDeltaClass::Added,
                target: ModelSqliteDeltaTarget::ForeignKey(table_name, fk.ref_table),
            });
        }
    }
    if deltas.is_empty() {
        deltas.push(ModelSqliteDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: ModelSqliteDeltaTarget::ForeignKey(table_name, 0),
        });
    }
    deltas
}

fn diff_indexes(
    table_name: u64,
    from_idxs: &[ModelIndexSpec],
    to_idxs: &[ModelIndexSpec],
) -> Vec<ModelSqliteDelta> {
    if from_idxs == to_idxs {
        return Vec::new();
    }
    let mut deltas = Vec::new();
    for idx in from_idxs {
        if !to_idxs.iter().any(|i| i.name == idx.name) {
            deltas.push(ModelSqliteDelta {
                delta_class: FingerprintDeltaClass::Missing,
                target: ModelSqliteDeltaTarget::Index(table_name, idx.name),
            });
        }
    }
    for idx in to_idxs {
        if !from_idxs.iter().any(|i| i.name == idx.name) {
            deltas.push(ModelSqliteDelta {
                delta_class: FingerprintDeltaClass::Added,
                target: ModelSqliteDeltaTarget::Index(table_name, idx.name),
            });
        }
    }
    for idx in from_idxs {
        if let Some(candidate) = to_idxs.iter().find(|i| i.name == idx.name)
            && candidate != idx
        {
            deltas.push(ModelSqliteDelta {
                delta_class: FingerprintDeltaClass::Changed,
                target: ModelSqliteDeltaTarget::Index(table_name, idx.name),
            });
        }
    }
    if deltas.is_empty() {
        deltas.push(ModelSqliteDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: ModelSqliteDeltaTarget::Index(table_name, 0),
        });
    }
    deltas
}

fn diff_table_pair(from_t: &ModelTableSpec, to_t: &ModelTableSpec) -> Vec<ModelSqliteDelta> {
    let mut deltas = Vec::new();
    if from_t.without_rowid != to_t.without_rowid || from_t.strict != to_t.strict {
        deltas.push(ModelSqliteDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: ModelSqliteDeltaTarget::Table(from_t.name),
        });
    }
    deltas.extend(diff_columns(from_t.name, &from_t.columns, &to_t.columns));
    deltas.extend(diff_foreign_keys(
        from_t.name,
        &from_t.foreign_keys,
        &to_t.foreign_keys,
    ));
    deltas.extend(diff_indexes(from_t.name, &from_t.indexes, &to_t.indexes));
    deltas
}

fn diff_tables(
    from_tables: &[ModelTableSpec],
    to_tables: &[ModelTableSpec],
) -> Vec<ModelSqliteDelta> {
    if from_tables == to_tables {
        return Vec::new();
    }
    let mut deltas = Vec::new();
    for t in from_tables {
        if !to_tables.iter().any(|u| u.name == t.name) {
            deltas.push(ModelSqliteDelta {
                delta_class: FingerprintDeltaClass::Missing,
                target: ModelSqliteDeltaTarget::Table(t.name),
            });
        }
    }
    for t in to_tables {
        if !from_tables.iter().any(|u| u.name == t.name) {
            deltas.push(ModelSqliteDelta {
                delta_class: FingerprintDeltaClass::Added,
                target: ModelSqliteDeltaTarget::Table(t.name),
            });
        }
    }
    for from_t in from_tables {
        if let Some(to_t) = to_tables.iter().find(|u| u.name == from_t.name) {
            deltas.extend(diff_table_pair(from_t, to_t));
        }
    }
    if deltas.is_empty() {
        deltas.push(ModelSqliteDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: ModelSqliteDeltaTarget::Table(0),
        });
    }
    deltas
}

/// Diff two SQLite contract fingerprints deterministically into classified
/// deltas.
///
/// Mirrors `modelDiffSqliteFingerprints` in
/// `formal/NascaProofs/SqliteContract.lean`.
#[must_use]
pub fn model_diff_sqlite_fingerprints(
    from: &ModelSqliteFingerprint,
    to: &ModelSqliteFingerprint,
) -> Vec<ModelSqliteDelta> {
    let mut deltas = diff_tables(&from.tables, &to.tables);
    if from.ledger != to.ledger {
        let delta_class = match (&from.ledger, &to.ledger) {
            (None, Some(_)) => FingerprintDeltaClass::Added,
            (Some(_), None) => FingerprintDeltaClass::Missing,
            _ => FingerprintDeltaClass::Changed,
        };
        deltas.push(ModelSqliteDelta {
            delta_class,
            target: ModelSqliteDeltaTarget::MigrationLedger,
        });
    }
    if from.pragmas != to.pragmas {
        let delta_class = match (&from.pragmas, &to.pragmas) {
            (None, Some(_)) => FingerprintDeltaClass::Added,
            (Some(_), None) => FingerprintDeltaClass::Missing,
            _ => FingerprintDeltaClass::Changed,
        };
        deltas.push(ModelSqliteDelta {
            delta_class,
            target: ModelSqliteDeltaTarget::Pragma,
        });
    }
    deltas
}

/// Validate observed SQLite runtime PRAGMAs against `required`.
///
/// Mirrors `modelValidatePragmas` in `formal/NascaProofs/SqliteContract.lean`.
#[must_use]
pub fn model_validate_pragmas(
    required: &ModelPragmaSpec,
    observed: &ModelObservedPragmas,
) -> Vec<ModelPragmaViolation> {
    let mut violations = Vec::new();
    if observed.journal_mode != required.journal_mode {
        violations.push(ModelPragmaViolation::JournalModeMismatch);
    }
    if model_synchronous_rank(observed.synchronous) < model_synchronous_rank(required.synchronous) {
        violations.push(ModelPragmaViolation::SynchronousTooLow);
    }
    if required.foreign_keys_on && !observed.foreign_keys_on {
        violations.push(ModelPragmaViolation::ForeignKeysDisabled);
    }
    if observed.busy_timeout_ms < required.busy_timeout_min_ms {
        violations.push(ModelPragmaViolation::BusyTimeoutTooLow);
    }
    violations
}

/// Compare an observed migration ledger against an expected ledger under
/// `Exact` or `PrefixMatch` version matching.
///
/// Mirrors `modelCompareLedger` in `formal/NascaProofs/SqliteContract.lean`.
#[must_use]
pub fn model_compare_ledger(
    mode: ModelLedgerMatchMode,
    expected: &ModelMigrationLedgerSpec,
    actual: &ModelMigrationLedgerSpec,
) -> Vec<ModelLedgerViolation> {
    let mut violations = Vec::new();
    if expected.table_name != actual.table_name {
        violations.push(ModelLedgerViolation::TableNameMismatch);
    }
    if expected.version_col != actual.version_col {
        violations.push(ModelLedgerViolation::VersionColMismatch);
    }
    if expected.applied_at_col != actual.applied_at_col {
        violations.push(ModelLedgerViolation::AppliedAtColMismatch);
    }
    let versions_ok = match mode {
        ModelLedgerMatchMode::Exact => expected.versions == actual.versions,
        ModelLedgerMatchMode::PrefixMatch => actual.versions.starts_with(&expected.versions),
    };
    if !versions_ok {
        violations.push(ModelLedgerViolation::VersionHistoryMismatch);
    }
    violations
}

/// Required SQLite evidence elements not present in `evidence.covered`.
///
/// Mirrors `sqliteUncovered` in `formal/NascaProofs/SqliteContract.lean`.
#[must_use]
pub fn model_sqlite_uncovered(evidence: &ModelSqlitePortEvidence) -> Vec<u64> {
    evidence
        .required
        .iter()
        .copied()
        .filter(|element| !evidence.covered.contains(element))
        .collect()
}

/// Whether SQLite evidence is absent or fails to support the contract.
///
/// Mirrors `sqliteEvidenceGap` in `formal/NascaProofs/SqliteContract.lean`.
#[must_use]
pub fn model_sqlite_evidence_gap(evidence: Option<&ModelSqlitePortEvidence>) -> bool {
    match evidence {
        None => true,
        Some(ev) => !model_sqlite_uncovered(ev).is_empty() || !ev.stale.is_empty(),
    }
}

fn sqlite_drift_fails(
    flags: PortFlags,
    from: &ModelSqliteFingerprint,
    to: &ModelSqliteFingerprint,
) -> bool {
    !model_diff_sqlite_fingerprints(from, to)
        .iter()
        .all(|delta| classify_delta(flags, delta.delta_class).allowed)
}

fn sqlite_runtime_drift(
    expected: &ModelSqliteFingerprint,
    runtime: Option<&ModelSqliteRuntimeCheck>,
) -> bool {
    let Some(check) = runtime else {
        return false;
    };
    let integrity_failed = !check.integrity_ok;
    let pragma_failed = match (&expected.pragmas, &check.observed_pragmas) {
        (Some(req), Some(obs)) => !model_validate_pragmas(req, obs).is_empty(),
        (Some(_), None) => true,
        (None, _) => false,
    };
    let ledger_failed = match (&expected.ledger, &check.observed_ledger) {
        (Some(exp), Some(obs)) => !model_compare_ledger(check.ledger_mode, exp, obs).is_empty(),
        (Some(_), None) => true,
        (None, _) => false,
    };
    integrity_failed || pragma_failed || ledger_failed
}

/// Evaluate the SQLite port gate under `flags`, enforcing failure precedence:
/// version skew (`5`) > missing evidence (`4`) > structural/pragma/ledger/integrity
/// drift (`3`) > pass (`0`).
///
/// Mirrors `modelSqlitePortGate` in `formal/NascaProofs/SqliteContract.lean`.
#[must_use]
pub fn model_sqlite_port_gate(
    flags: PortFlags,
    from: &ModelSqliteFingerprint,
    to: &ModelSqliteFingerprint,
    evidence: Option<&ModelSqlitePortEvidence>,
    runtime: Option<&ModelSqliteRuntimeCheck>,
) -> GateDecision {
    let skew_failed = skew_fails(flags, from.version, to.version);
    let evidence_failed =
        evidence_missing_fails(model_sqlite_evidence_gap(evidence), flags.skip_evidence);
    let drift_failed = sqlite_drift_fails(flags, from, to) || sqlite_runtime_drift(from, runtime);
    decide_gate(skew_failed, evidence_failed, drift_failed)
}
