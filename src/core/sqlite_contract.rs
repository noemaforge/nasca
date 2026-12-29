//! Pure SQLite / SQL schema and migration contract model mirroring
//! `formal/NascaProofs/SqliteContract.lean` (issue #221).
//!
//! This module is 100% pure: zero I/O, zero SQLite driver calls, zero
//! filesystem access.

mod model;

pub use self::model::{
    ModelColumnSpec, ModelFkAction, ModelForeignKeySpec, ModelIndexSpec, ModelJournalMode,
    ModelLedgerMatchMode, ModelLedgerViolation, ModelMigrationLedgerSpec, ModelObservedPragmas,
    ModelPragmaSpec, ModelPragmaViolation, ModelSqliteContractSpec, ModelSqliteDelta,
    ModelSqliteDeltaTarget, ModelSqliteFingerprint, ModelSqlitePortEvidence,
    ModelSqliteRuntimeCheck, ModelSynchronousMode, ModelTableSpec, ModelTypeAffinity,
    model_compare_ledger, model_diff_sqlite_fingerprints, model_fk_action_rank,
    model_sqlite_evidence_gap, model_sqlite_fingerprint, model_sqlite_port_gate,
    model_sqlite_uncovered, model_synchronous_rank, model_validate_pragmas,
};
