//! Pure SQLite / SQL schema and migration contract model mirroring
//! `formal/NascaProofs/SqliteContract.lean` (issue #221).
//!
//! This module is 100% pure: zero I/O, zero SQLite driver calls, zero
//! filesystem access.

mod brief;
mod ddl;
mod fingerprint;
mod model;
mod port_gate;
mod schema;

#[cfg(test)]
mod tests;

pub use self::brief::{
    SqlitePortBriefManifest, SqliteTableBrief, build_sqlite_briefs, render_sqlite_store_markdown,
    render_sqlite_table_markdown,
};
pub use self::ddl::{
    SqliteDdlExtraction, extract_ddl_from_files, parse_index_partial_from_create_sql,
    parse_table_options_from_create_sql,
};
pub use self::fingerprint::{
    SqliteColumnFingerprint, SqliteContractFingerprint, SqliteDelta, SqliteDeltaTarget,
    SqliteForeignKeyFingerprint, SqliteIndexFingerprint, SqliteLedgerFingerprint,
    SqlitePragmaFingerprint, SqliteTableFingerprint, diff_sqlite_fingerprints,
    sqlite_contract_fingerprint, sqlite_fingerprint_sha256,
};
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
pub use self::port_gate::{
    SqliteDocPortEvidence, SqliteDocRuntimeCheck, SqliteLedgerViolationKind,
    SqlitePragmaViolationKind, compare_ledger, sqlite_doc_uncovered, sqlite_port_gate,
    validate_pragmas,
};
pub use self::schema::{
    SQLITE_CONTRACT_VERSION, SQLITE_FINGERPRINT_VERSION, SqliteColumnDoc, SqliteContractDoc,
    SqliteFkAction, SqliteForeignKeyDoc, SqliteIndexDoc, SqliteJournalMode, SqliteLedgerMatchMode,
    SqliteMigrationLedgerDoc, SqliteObservedPragmas, SqlitePragmaDoc, SqliteSynchronousMode,
    SqliteTableDoc, SqliteTypeAffinity,
};
