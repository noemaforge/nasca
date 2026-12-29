use super::port_gate::{encode_gate_decision, parse_gate_decision, parse_port_flags};
use super::*;
use crate::core::sqlite_contract::{
    ModelColumnSpec, ModelFkAction, ModelForeignKeySpec, ModelIndexSpec, ModelJournalMode,
    ModelLedgerMatchMode, ModelLedgerViolation, ModelMigrationLedgerSpec, ModelObservedPragmas,
    ModelPragmaSpec, ModelPragmaViolation, ModelSqliteContractSpec, ModelSqliteDelta,
    ModelSqliteDeltaTarget, ModelSqlitePortEvidence, ModelSqliteRuntimeCheck, ModelSynchronousMode,
    ModelTableSpec, ModelTypeAffinity, model_compare_ledger, model_diff_sqlite_fingerprints,
    model_sqlite_fingerprint, model_sqlite_port_gate, model_validate_pragmas,
};

fn parse_type_affinity(value: &Value) -> ModelTypeAffinity {
    match expect_str(value, "ModelTypeAffinity") {
        "integer" => ModelTypeAffinity::Integer,
        "text" => ModelTypeAffinity::Text,
        "real" => ModelTypeAffinity::Real,
        "blob" => ModelTypeAffinity::Blob,
        "numeric" => ModelTypeAffinity::Numeric,
        other => panic!("unknown ModelTypeAffinity {other:?}"),
    }
}

fn encode_type_affinity(affinity: ModelTypeAffinity) -> Value {
    json!(match affinity {
        ModelTypeAffinity::Integer => "integer",
        ModelTypeAffinity::Text => "text",
        ModelTypeAffinity::Real => "real",
        ModelTypeAffinity::Blob => "blob",
        ModelTypeAffinity::Numeric => "numeric",
    })
}

fn parse_fk_action(value: &Value) -> ModelFkAction {
    match expect_str(value, "ModelFkAction") {
        "noAction" => ModelFkAction::NoAction,
        "restrict" => ModelFkAction::Restrict,
        "setNull" => ModelFkAction::SetNull,
        "setDefault" => ModelFkAction::SetDefault,
        "cascade" => ModelFkAction::Cascade,
        other => panic!("unknown ModelFkAction {other:?}"),
    }
}

fn encode_fk_action(action: ModelFkAction) -> Value {
    json!(match action {
        ModelFkAction::NoAction => "noAction",
        ModelFkAction::Restrict => "restrict",
        ModelFkAction::SetNull => "setNull",
        ModelFkAction::SetDefault => "setDefault",
        ModelFkAction::Cascade => "cascade",
    })
}

fn parse_journal_mode(value: &Value) -> ModelJournalMode {
    match expect_str(value, "ModelJournalMode") {
        "delete" => ModelJournalMode::Delete,
        "truncate" => ModelJournalMode::Truncate,
        "persist" => ModelJournalMode::Persist,
        "memory" => ModelJournalMode::Memory,
        "wal" => ModelJournalMode::Wal,
        "off" => ModelJournalMode::Off,
        other => panic!("unknown ModelJournalMode {other:?}"),
    }
}

fn encode_journal_mode(mode: ModelJournalMode) -> Value {
    json!(match mode {
        ModelJournalMode::Delete => "delete",
        ModelJournalMode::Truncate => "truncate",
        ModelJournalMode::Persist => "persist",
        ModelJournalMode::Memory => "memory",
        ModelJournalMode::Wal => "wal",
        ModelJournalMode::Off => "off",
    })
}

fn parse_synchronous_mode(value: &Value) -> ModelSynchronousMode {
    match expect_str(value, "ModelSynchronousMode") {
        "off" => ModelSynchronousMode::Off,
        "normal" => ModelSynchronousMode::Normal,
        "full" => ModelSynchronousMode::Full,
        "extra" => ModelSynchronousMode::Extra,
        other => panic!("unknown ModelSynchronousMode {other:?}"),
    }
}

fn encode_synchronous_mode(mode: ModelSynchronousMode) -> Value {
    json!(match mode {
        ModelSynchronousMode::Off => "off",
        ModelSynchronousMode::Normal => "normal",
        ModelSynchronousMode::Full => "full",
        ModelSynchronousMode::Extra => "extra",
    })
}

fn parse_column_spec(value: &Value) -> ModelColumnSpec {
    let obj = expect_object(value, "ModelColumnSpec");
    ModelColumnSpec {
        name: expect_u64(get(obj, "name", "ModelColumnSpec"), "name"),
        type_affinity: parse_type_affinity(get(obj, "typeAffinity", "ModelColumnSpec")),
        nullable: expect_bool(get(obj, "nullable", "ModelColumnSpec"), "nullable"),
        primary_key: expect_bool(get(obj, "primaryKey", "ModelColumnSpec"), "primaryKey"),
        unique: expect_bool(get(obj, "unique", "ModelColumnSpec"), "unique"),
        has_default: expect_bool(get(obj, "hasDefault", "ModelColumnSpec"), "hasDefault"),
        default_tag: parse_opt_nat(get(obj, "defaultTag", "ModelColumnSpec"), "defaultTag"),
    }
}

fn encode_column_spec(c: &ModelColumnSpec) -> Value {
    json!({
        "name": c.name,
        "typeAffinity": encode_type_affinity(c.type_affinity),
        "nullable": c.nullable,
        "primaryKey": c.primary_key,
        "unique": c.unique,
        "hasDefault": c.has_default,
        "defaultTag": encode_opt_nat(c.default_tag),
    })
}

fn parse_fk_spec(value: &Value) -> ModelForeignKeySpec {
    let obj = expect_object(value, "ModelForeignKeySpec");
    ModelForeignKeySpec {
        from_cols: parse_u64_list(get(obj, "fromCols", "ModelForeignKeySpec"), "fromCols"),
        ref_table: expect_u64(get(obj, "refTable", "ModelForeignKeySpec"), "refTable"),
        ref_cols: parse_u64_list(get(obj, "refCols", "ModelForeignKeySpec"), "refCols"),
        on_delete: parse_fk_action(get(obj, "onDelete", "ModelForeignKeySpec")),
        on_update: parse_fk_action(get(obj, "onUpdate", "ModelForeignKeySpec")),
    }
}

fn encode_fk_spec(fk: &ModelForeignKeySpec) -> Value {
    json!({
        "fromCols": fk.from_cols,
        "refTable": fk.ref_table,
        "refCols": fk.ref_cols,
        "onDelete": encode_fk_action(fk.on_delete),
        "onUpdate": encode_fk_action(fk.on_update),
    })
}

fn parse_index_spec(value: &Value) -> ModelIndexSpec {
    let obj = expect_object(value, "ModelIndexSpec");
    ModelIndexSpec {
        name: expect_u64(get(obj, "name", "ModelIndexSpec"), "name"),
        table: expect_u64(get(obj, "table", "ModelIndexSpec"), "table"),
        cols: parse_u64_list(get(obj, "cols", "ModelIndexSpec"), "cols"),
        is_unique: expect_bool(get(obj, "isUnique", "ModelIndexSpec"), "isUnique"),
        is_partial: expect_bool(get(obj, "isPartial", "ModelIndexSpec"), "isPartial"),
    }
}

fn encode_index_spec(idx: &ModelIndexSpec) -> Value {
    json!({
        "name": idx.name,
        "table": idx.table,
        "cols": idx.cols,
        "isUnique": idx.is_unique,
        "isPartial": idx.is_partial,
    })
}

fn parse_table_spec(value: &Value) -> ModelTableSpec {
    let obj = expect_object(value, "ModelTableSpec");
    ModelTableSpec {
        name: expect_u64(get(obj, "name", "ModelTableSpec"), "name"),
        columns: parse_vec(
            get(obj, "columns", "ModelTableSpec"),
            "columns",
            parse_column_spec,
        ),
        foreign_keys: parse_vec(
            get(obj, "foreignKeys", "ModelTableSpec"),
            "foreignKeys",
            parse_fk_spec,
        ),
        indexes: parse_vec(
            get(obj, "indexes", "ModelTableSpec"),
            "indexes",
            parse_index_spec,
        ),
        without_rowid: expect_bool(get(obj, "withoutRowid", "ModelTableSpec"), "withoutRowid"),
        strict: expect_bool(get(obj, "strict", "ModelTableSpec"), "strict"),
    }
}

fn encode_table_spec(t: &ModelTableSpec) -> Value {
    json!({
        "name": t.name,
        "columns": t.columns.iter().map(encode_column_spec).collect::<Vec<_>>(),
        "foreignKeys": t.foreign_keys.iter().map(encode_fk_spec).collect::<Vec<_>>(),
        "indexes": t.indexes.iter().map(encode_index_spec).collect::<Vec<_>>(),
        "withoutRowid": t.without_rowid,
        "strict": t.strict,
    })
}

fn parse_ledger_spec(value: &Value) -> ModelMigrationLedgerSpec {
    let obj = expect_object(value, "ModelMigrationLedgerSpec");
    ModelMigrationLedgerSpec {
        table_name: expect_u64(
            get(obj, "tableName", "ModelMigrationLedgerSpec"),
            "tableName",
        ),
        version_col: expect_u64(
            get(obj, "versionCol", "ModelMigrationLedgerSpec"),
            "versionCol",
        ),
        applied_at_col: parse_opt_nat(
            get(obj, "appliedAtCol", "ModelMigrationLedgerSpec"),
            "appliedAtCol",
        ),
        versions: parse_u64_list(get(obj, "versions", "ModelMigrationLedgerSpec"), "versions"),
    }
}

fn encode_ledger_spec(l: &ModelMigrationLedgerSpec) -> Value {
    json!({
        "tableName": l.table_name,
        "versionCol": l.version_col,
        "appliedAtCol": encode_opt_nat(l.applied_at_col),
        "versions": l.versions,
    })
}

fn parse_opt_ledger(value: &Value) -> Option<ModelMigrationLedgerSpec> {
    (!value.is_null()).then(|| parse_ledger_spec(value))
}

fn parse_pragma_spec(value: &Value) -> ModelPragmaSpec {
    let obj = expect_object(value, "ModelPragmaSpec");
    ModelPragmaSpec {
        journal_mode: parse_journal_mode(get(obj, "journalMode", "ModelPragmaSpec")),
        synchronous: parse_synchronous_mode(get(obj, "synchronous", "ModelPragmaSpec")),
        foreign_keys_on: expect_bool(
            get(obj, "foreignKeysOn", "ModelPragmaSpec"),
            "foreignKeysOn",
        ),
        busy_timeout_min_ms: expect_u64(
            get(obj, "busyTimeoutMinMs", "ModelPragmaSpec"),
            "busyTimeoutMinMs",
        ),
    }
}

fn encode_pragma_spec(p: &ModelPragmaSpec) -> Value {
    json!({
        "journalMode": encode_journal_mode(p.journal_mode),
        "synchronous": encode_synchronous_mode(p.synchronous),
        "foreignKeysOn": p.foreign_keys_on,
        "busyTimeoutMinMs": p.busy_timeout_min_ms,
    })
}

fn parse_opt_pragma_spec(value: &Value) -> Option<ModelPragmaSpec> {
    (!value.is_null()).then(|| parse_pragma_spec(value))
}

fn parse_contract_spec(value: &Value) -> ModelSqliteContractSpec {
    let obj = expect_object(value, "ModelSqliteContractSpec");
    ModelSqliteContractSpec {
        version: expect_u64(get(obj, "version", "ModelSqliteContractSpec"), "version"),
        tables: parse_vec(
            get(obj, "tables", "ModelSqliteContractSpec"),
            "tables",
            parse_table_spec,
        ),
        ledger: parse_opt_ledger(get(obj, "ledger", "ModelSqliteContractSpec")),
        pragmas: parse_opt_pragma_spec(get(obj, "pragmas", "ModelSqliteContractSpec")),
    }
}

fn encode_contract_spec(spec: &ModelSqliteContractSpec) -> Value {
    json!({
        "version": spec.version,
        "tables": spec.tables.iter().map(encode_table_spec).collect::<Vec<_>>(),
        "ledger": spec.ledger.as_ref().map_or(Value::Null, encode_ledger_spec),
        "pragmas": spec.pragmas.as_ref().map_or(Value::Null, encode_pragma_spec),
    })
}

fn parse_delta_target(value: &Value) -> ModelSqliteDeltaTarget {
    if let Some(s) = value.as_str() {
        return match s {
            "migrationLedger" => ModelSqliteDeltaTarget::MigrationLedger,
            "pragma" => ModelSqliteDeltaTarget::Pragma,
            other => panic!("unknown ModelSqliteDeltaTarget {other:?}"),
        };
    }
    let arr = expect_array(value, "ModelSqliteDeltaTarget");
    match expect_str(&arr[0], "ModelSqliteDeltaTarget tag") {
        "table" => {
            assert_eq!(arr.len(), 2);
            ModelSqliteDeltaTarget::Table(expect_u64(&arr[1], "tableName"))
        }
        "column" => {
            assert_eq!(arr.len(), 3);
            ModelSqliteDeltaTarget::Column(
                expect_u64(&arr[1], "tableName"),
                expect_u64(&arr[2], "columnName"),
            )
        }
        "foreignKey" => {
            assert_eq!(arr.len(), 3);
            ModelSqliteDeltaTarget::ForeignKey(
                expect_u64(&arr[1], "tableName"),
                expect_u64(&arr[2], "refTable"),
            )
        }
        "index" => {
            assert_eq!(arr.len(), 3);
            ModelSqliteDeltaTarget::Index(
                expect_u64(&arr[1], "tableName"),
                expect_u64(&arr[2], "indexName"),
            )
        }
        other => panic!("unknown ModelSqliteDeltaTarget tag {other:?}"),
    }
}

fn encode_delta_target(target: &ModelSqliteDeltaTarget) -> Value {
    match target {
        ModelSqliteDeltaTarget::Table(t) => json!(["table", t]),
        ModelSqliteDeltaTarget::Column(t, c) => json!(["column", t, c]),
        ModelSqliteDeltaTarget::ForeignKey(t, r) => json!(["foreignKey", t, r]),
        ModelSqliteDeltaTarget::Index(t, i) => json!(["index", t, i]),
        ModelSqliteDeltaTarget::MigrationLedger => json!("migrationLedger"),
        ModelSqliteDeltaTarget::Pragma => json!("pragma"),
    }
}

fn parse_sqlite_delta(value: &Value) -> ModelSqliteDelta {
    let obj = expect_object(value, "ModelSqliteDelta");
    ModelSqliteDelta {
        delta_class: parse_delta_class(get(obj, "deltaClass", "ModelSqliteDelta")),
        target: parse_delta_target(get(obj, "target", "ModelSqliteDelta")),
    }
}

fn encode_sqlite_delta(delta: &ModelSqliteDelta) -> Value {
    let class = match delta.delta_class {
        FingerprintDeltaClass::Added => "added",
        FingerprintDeltaClass::Missing => "missing",
        FingerprintDeltaClass::Changed => "changed",
    };
    json!({
        "deltaClass": class,
        "target": encode_delta_target(&delta.target),
    })
}

fn parse_observed_pragmas(value: &Value) -> ModelObservedPragmas {
    let obj = expect_object(value, "ModelObservedPragmas");
    ModelObservedPragmas {
        journal_mode: parse_journal_mode(get(obj, "journalMode", "ModelObservedPragmas")),
        synchronous: parse_synchronous_mode(get(obj, "synchronous", "ModelObservedPragmas")),
        foreign_keys_on: expect_bool(
            get(obj, "foreignKeysOn", "ModelObservedPragmas"),
            "foreignKeysOn",
        ),
        busy_timeout_ms: expect_u64(
            get(obj, "busyTimeoutMs", "ModelObservedPragmas"),
            "busyTimeoutMs",
        ),
    }
}

fn parse_pragma_violation(value: &Value) -> ModelPragmaViolation {
    match expect_str(value, "ModelPragmaViolation") {
        "journalModeMismatch" => ModelPragmaViolation::JournalModeMismatch,
        "synchronousTooLow" => ModelPragmaViolation::SynchronousTooLow,
        "foreignKeysDisabled" => ModelPragmaViolation::ForeignKeysDisabled,
        "busyTimeoutTooLow" => ModelPragmaViolation::BusyTimeoutTooLow,
        other => panic!("unknown ModelPragmaViolation {other:?}"),
    }
}

fn encode_pragma_violation(v: &ModelPragmaViolation) -> Value {
    json!(match v {
        ModelPragmaViolation::JournalModeMismatch => "journalModeMismatch",
        ModelPragmaViolation::SynchronousTooLow => "synchronousTooLow",
        ModelPragmaViolation::ForeignKeysDisabled => "foreignKeysDisabled",
        ModelPragmaViolation::BusyTimeoutTooLow => "busyTimeoutTooLow",
    })
}

fn parse_ledger_match_mode(value: &Value) -> ModelLedgerMatchMode {
    match expect_str(value, "ModelLedgerMatchMode") {
        "exact" => ModelLedgerMatchMode::Exact,
        "prefixMatch" => ModelLedgerMatchMode::PrefixMatch,
        other => panic!("unknown ModelLedgerMatchMode {other:?}"),
    }
}

fn parse_ledger_violation(value: &Value) -> ModelLedgerViolation {
    match expect_str(value, "ModelLedgerViolation") {
        "tableNameMismatch" => ModelLedgerViolation::TableNameMismatch,
        "versionColMismatch" => ModelLedgerViolation::VersionColMismatch,
        "appliedAtColMismatch" => ModelLedgerViolation::AppliedAtColMismatch,
        "versionHistoryMismatch" => ModelLedgerViolation::VersionHistoryMismatch,
        other => panic!("unknown ModelLedgerViolation {other:?}"),
    }
}

fn encode_ledger_violation(v: &ModelLedgerViolation) -> Value {
    json!(match v {
        ModelLedgerViolation::TableNameMismatch => "tableNameMismatch",
        ModelLedgerViolation::VersionColMismatch => "versionColMismatch",
        ModelLedgerViolation::AppliedAtColMismatch => "appliedAtColMismatch",
        ModelLedgerViolation::VersionHistoryMismatch => "versionHistoryMismatch",
    })
}

fn parse_opt_port_evidence(value: &Value) -> Option<ModelSqlitePortEvidence> {
    if value.is_null() {
        return None;
    }
    let obj = expect_object(value, "ModelSqlitePortEvidence");
    Some(ModelSqlitePortEvidence {
        required: parse_u64_list(get(obj, "required", "ModelSqlitePortEvidence"), "required"),
        covered: parse_u64_list(get(obj, "covered", "ModelSqlitePortEvidence"), "covered"),
        stale: parse_u64_list(get(obj, "stale", "ModelSqlitePortEvidence"), "stale"),
    })
}

fn parse_opt_runtime_check(value: &Value) -> Option<ModelSqliteRuntimeCheck> {
    if value.is_null() {
        return None;
    }
    let obj = expect_object(value, "ModelSqliteRuntimeCheck");
    let obs_pragmas = get(obj, "observedPragmas", "ModelSqliteRuntimeCheck");
    Some(ModelSqliteRuntimeCheck {
        observed_pragmas: (!obs_pragmas.is_null()).then(|| parse_observed_pragmas(obs_pragmas)),
        observed_ledger: parse_opt_ledger(get(obj, "observedLedger", "ModelSqliteRuntimeCheck")),
        ledger_mode: parse_ledger_match_mode(get(obj, "ledgerMode", "ModelSqliteRuntimeCheck")),
        integrity_ok: expect_bool(
            get(obj, "integrityOk", "ModelSqliteRuntimeCheck"),
            "integrityOk",
        ),
    })
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
        ("SqliteContract", "model_sqlite_fingerprint") => replay(
            model,
            rust_name,
            cases,
            parse_contract_spec,
            |spec| model_sqlite_fingerprint(&spec),
            parse_contract_spec,
            encode_contract_spec,
        ),
        ("SqliteContract", "model_diff_sqlite_fingerprints") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "modelDiffSqliteFingerprints input");
                (
                    parse_contract_spec(get(obj, "from", "modelDiffSqliteFingerprints")),
                    parse_contract_spec(get(obj, "to", "modelDiffSqliteFingerprints")),
                )
            },
            |(from, to)| model_diff_sqlite_fingerprints(&from, &to),
            |v| parse_vec(v, "ModelSqliteDelta list", parse_sqlite_delta),
            |deltas| json!(deltas.iter().map(encode_sqlite_delta).collect::<Vec<_>>()),
        ),
        ("SqliteContract", "model_validate_pragmas") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "modelValidatePragmas input");
                (
                    parse_pragma_spec(get(obj, "required", "modelValidatePragmas")),
                    parse_observed_pragmas(get(obj, "observed", "modelValidatePragmas")),
                )
            },
            |(req, obs)| model_validate_pragmas(&req, &obs),
            |v| parse_vec(v, "ModelPragmaViolation list", parse_pragma_violation),
            |vs| json!(vs.iter().map(encode_pragma_violation).collect::<Vec<_>>()),
        ),
        ("SqliteContract", "model_compare_ledger") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "modelCompareLedger input");
                (
                    parse_ledger_match_mode(get(obj, "mode", "modelCompareLedger")),
                    parse_ledger_spec(get(obj, "expected", "modelCompareLedger")),
                    parse_ledger_spec(get(obj, "actual", "modelCompareLedger")),
                )
            },
            |(mode, expected, actual)| model_compare_ledger(mode, &expected, &actual),
            |v| parse_vec(v, "ModelLedgerViolation list", parse_ledger_violation),
            |vs| json!(vs.iter().map(encode_ledger_violation).collect::<Vec<_>>()),
        ),
        ("SqliteContract", "model_sqlite_port_gate") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "modelSqlitePortGate input");
                (
                    parse_port_flags(get(obj, "flags", "modelSqlitePortGate")),
                    parse_contract_spec(get(obj, "from", "modelSqlitePortGate")),
                    parse_contract_spec(get(obj, "to", "modelSqlitePortGate")),
                    parse_opt_port_evidence(get(obj, "evidence", "modelSqlitePortGate")),
                    parse_opt_runtime_check(get(obj, "runtime", "modelSqlitePortGate")),
                )
            },
            |(flags, from, to, ev, rt)| {
                model_sqlite_port_gate(flags, &from, &to, ev.as_ref(), rt.as_ref())
            },
            parse_gate_decision,
            encode_gate_decision,
        ),
        _ => return None,
    };
    Some(count)
}
