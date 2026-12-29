//! Concrete SQLite port-gate decision wrappers delegating directly to the
//! Lean-mirrored functions in [`super::model`] and reusing
//! [`crate::core::port_gate`] exit codes (`0` pass, `3` drift, `4` missing
//! evidence, `5` skew).

use serde::{Deserialize, Serialize};

use crate::core::port_gate::{GateDecision, PortFlags};

use super::fingerprint::{SqliteContractFingerprint, SqliteInterner, pragma_doc_to_model};
use super::model::{
    ModelLedgerViolation, ModelObservedPragmas, ModelPragmaViolation, ModelSqlitePortEvidence,
    ModelSqliteRuntimeCheck, model_compare_ledger, model_sqlite_fingerprint,
    model_sqlite_port_gate, model_validate_pragmas,
};
use super::schema::{
    SqliteLedgerMatchMode, SqliteMigrationLedgerDoc, SqliteObservedPragmas, SqlitePragmaDoc,
};

/// Concrete evidence coverage summary for a SQLite contract port gate.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SqliteDocPortEvidence {
    #[serde(default)]
    pub required: Vec<String>,
    #[serde(default)]
    pub covered: Vec<String>,
    #[serde(default)]
    pub stale: Vec<String>,
}

/// Optional live-database runtime verification inputs for [`sqlite_port_gate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqliteDocRuntimeCheck {
    pub observed_pragmas: Option<SqliteObservedPragmas>,
    pub observed_ledger: Option<SqliteMigrationLedgerDoc>,
    pub ledger_mode: SqliteLedgerMatchMode,
    pub integrity_ok: bool,
    pub foreign_key_check_ok: bool,
}

/// Serializable PRAGMA violation kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SqlitePragmaViolationKind {
    JournalModeMismatch,
    SynchronousTooLow,
    ForeignKeysDisabled,
    BusyTimeoutTooLow,
}

impl From<ModelPragmaViolation> for SqlitePragmaViolationKind {
    fn from(v: ModelPragmaViolation) -> Self {
        match v {
            ModelPragmaViolation::JournalModeMismatch => Self::JournalModeMismatch,
            ModelPragmaViolation::SynchronousTooLow => Self::SynchronousTooLow,
            ModelPragmaViolation::ForeignKeysDisabled => Self::ForeignKeysDisabled,
            ModelPragmaViolation::BusyTimeoutTooLow => Self::BusyTimeoutTooLow,
        }
    }
}

/// Serializable migration ledger violation kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SqliteLedgerViolationKind {
    TableNameMismatch,
    VersionColMismatch,
    AppliedAtColMismatch,
    VersionHistoryMismatch,
}

impl From<ModelLedgerViolation> for SqliteLedgerViolationKind {
    fn from(v: ModelLedgerViolation) -> Self {
        match v {
            ModelLedgerViolation::TableNameMismatch => Self::TableNameMismatch,
            ModelLedgerViolation::VersionColMismatch => Self::VersionColMismatch,
            ModelLedgerViolation::AppliedAtColMismatch => Self::AppliedAtColMismatch,
            ModelLedgerViolation::VersionHistoryMismatch => Self::VersionHistoryMismatch,
        }
    }
}

/// Validate observed SQLite runtime PRAGMAs against `required`, delegating to
/// [`model_validate_pragmas`].
#[must_use]
pub fn validate_pragmas(
    required: &SqlitePragmaDoc,
    observed: &SqliteObservedPragmas,
) -> Vec<SqlitePragmaViolationKind> {
    let req = pragma_doc_to_model(required);
    let obs = ModelObservedPragmas {
        journal_mode: observed.journal_mode.to_model(),
        synchronous: observed.synchronous.to_model(),
        foreign_keys_on: observed.foreign_keys_on,
        busy_timeout_ms: observed.busy_timeout_ms,
    };
    model_validate_pragmas(&req, &obs)
        .into_iter()
        .map(SqlitePragmaViolationKind::from)
        .collect()
}

/// Compare an observed migration ledger against an expected ledger under
/// `Exact` or `PrefixMatch`, delegating to [`model_compare_ledger`].
#[must_use]
pub fn compare_ledger(
    mode: SqliteLedgerMatchMode,
    expected: &SqliteMigrationLedgerDoc,
    actual: &SqliteMigrationLedgerDoc,
) -> Vec<SqliteLedgerViolationKind> {
    let interner = SqliteInterner::from_ledgers(&[expected, actual]);
    let exp_m = interner.encode_ledger(expected);
    let act_m = interner.encode_ledger(actual);
    model_compare_ledger(mode.to_model(), &exp_m, &act_m)
        .into_iter()
        .map(SqliteLedgerViolationKind::from)
        .collect()
}

/// Required concrete evidence elements not listed in `evidence.covered`.
#[must_use]
pub fn sqlite_doc_uncovered(evidence: &SqliteDocPortEvidence) -> Vec<String> {
    evidence
        .required
        .iter()
        .filter(|el| !evidence.covered.contains(el))
        .cloned()
        .collect()
}

/// Evaluate the SQLite port gate over two concrete fingerprints, optional
/// evidence coverage, and optional live-runtime verification inputs.
///
/// Enforces precedence: version skew (`5`) > missing/stale evidence (`4`) >
/// structural/pragma/ledger/integrity/FK drift (`3`) > pass (`0`).
#[must_use]
pub fn sqlite_port_gate(
    flags: PortFlags,
    from: &SqliteContractFingerprint,
    to: &SqliteContractFingerprint,
    evidence: Option<&SqliteDocPortEvidence>,
    runtime: Option<&SqliteDocRuntimeCheck>,
) -> GateDecision {
    let mut extras: Vec<&str> = Vec::new();
    if let Some(ev) = evidence {
        for s in &ev.required {
            extras.push(s.as_str());
        }
        for s in &ev.covered {
            extras.push(s.as_str());
        }
        for s in &ev.stale {
            extras.push(s.as_str());
        }
    }
    if let Some(rt) = runtime
        && let Some(ledger) = &rt.observed_ledger
    {
        extras.push(ledger.table_name.as_str());
        extras.push(ledger.version_col.as_str());
        if let Some(a) = &ledger.applied_at_col {
            extras.push(a.as_str());
        }
        for v in &ledger.versions {
            extras.push(v.as_str());
        }
    }

    let interner = SqliteInterner::from_fingerprints(&[from, to], &extras);
    let model_from = model_sqlite_fingerprint(&interner.encode_fingerprint(from));
    let model_to = model_sqlite_fingerprint(&interner.encode_fingerprint(to));

    let model_ev = evidence.map(|ev| ModelSqlitePortEvidence {
        required: ev.required.iter().map(|s| interner.encode(s)).collect(),
        covered: ev.covered.iter().map(|s| interner.encode(s)).collect(),
        stale: ev.stale.iter().map(|s| interner.encode(s)).collect(),
    });

    let model_rt = runtime.map(|rt| ModelSqliteRuntimeCheck {
        observed_pragmas: rt.observed_pragmas.as_ref().map(|p| ModelObservedPragmas {
            journal_mode: p.journal_mode.to_model(),
            synchronous: p.synchronous.to_model(),
            foreign_keys_on: p.foreign_keys_on,
            busy_timeout_ms: p.busy_timeout_ms,
        }),
        observed_ledger: rt
            .observed_ledger
            .as_ref()
            .map(|l| interner.encode_ledger(l)),
        ledger_mode: rt.ledger_mode.to_model(),
        integrity_ok: rt.integrity_ok && rt.foreign_key_check_ok,
    });

    model_sqlite_port_gate(
        flags,
        &model_from,
        &model_to,
        model_ev.as_ref(),
        model_rt.as_ref(),
    )
}
