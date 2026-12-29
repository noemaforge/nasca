//! Canonical SQLite contract fingerprinting, diffing, SHA-256 digest, and
//! deterministic mapping onto the Lean-mirrored abstract model (issue #221).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::core::fingerprint::FingerprintDeltaClass;
use crate::io::sha256::sha256_hex;

use super::model::{
    ModelColumnSpec, ModelForeignKeySpec, ModelIndexSpec, ModelMigrationLedgerSpec,
    ModelPragmaSpec, ModelSqliteContractSpec, ModelTableSpec, model_diff_sqlite_fingerprints,
    model_fk_action_rank, model_sqlite_fingerprint,
};
use super::schema::{
    SqliteContractDoc, SqliteFkAction, SqliteJournalMode, SqliteMigrationLedgerDoc,
    SqlitePragmaDoc, SqliteSynchronousMode, SqliteTypeAffinity,
};

/// Canonical column representation inside [`SqliteTableFingerprint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteColumnFingerprint {
    pub name: String,
    pub type_affinity: SqliteTypeAffinity,
    pub nullable: bool,
    pub primary_key: bool,
    pub unique: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_expr: Option<String>,
}

/// Canonical foreign key representation inside [`SqliteTableFingerprint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteForeignKeyFingerprint {
    pub from_cols: Vec<String>,
    pub ref_table: String,
    pub ref_cols: Vec<String>,
    pub on_delete: SqliteFkAction,
    pub on_update: SqliteFkAction,
}

/// Canonical index representation inside [`SqliteTableFingerprint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteIndexFingerprint {
    pub name: String,
    pub table: String,
    pub cols: Vec<String>,
    pub is_unique: bool,
    pub is_partial: bool,
}

/// Canonical table representation inside [`SqliteContractFingerprint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteTableFingerprint {
    pub name: String,
    pub columns: Vec<SqliteColumnFingerprint>,
    pub foreign_keys: Vec<SqliteForeignKeyFingerprint>,
    pub indexes: Vec<SqliteIndexFingerprint>,
    pub without_rowid: bool,
    pub strict: bool,
}

/// Canonical migration ledger representation inside [`SqliteContractFingerprint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteLedgerFingerprint {
    pub table_name: String,
    pub version_col: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_at_col: Option<String>,
    pub versions: Vec<String>,
}

/// Canonical PRAGMA contract representation inside [`SqliteContractFingerprint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlitePragmaFingerprint {
    pub journal_mode: SqliteJournalMode,
    pub synchronous: SqliteSynchronousMode,
    pub foreign_keys_on: bool,
    pub busy_timeout_min_ms: u64,
}

/// Canonical, provenance-free SQLite contract fingerprint.
///
/// Two contracts differing only in declaration order, citations, or raw
/// declared SQL type aliases with identical affinity produce identical
/// fingerprints and SHA-256 digests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteContractFingerprint {
    pub version: u64,
    pub tables: Vec<SqliteTableFingerprint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<SqliteLedgerFingerprint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pragmas: Option<SqlitePragmaFingerprint>,
}

/// Target element identified by a concrete [`SqliteDelta`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SqliteDeltaTarget {
    Table { table: String },
    Column { table: String, column: String },
    ForeignKey { table: String, ref_table: String },
    Index { table: String, index: String },
    MigrationLedger,
    Pragma,
}

/// One classified structural delta between two [`SqliteContractFingerprint`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteDelta {
    pub class: FingerprintDeltaClass,
    pub target: SqliteDeltaTarget,
}

/// Build the canonical [`SqliteContractFingerprint`] of a [`SqliteContractDoc`].
#[must_use]
pub fn sqlite_contract_fingerprint(doc: &SqliteContractDoc) -> SqliteContractFingerprint {
    let mut tables: Vec<SqliteTableFingerprint> = doc
        .tables
        .iter()
        .map(|table| {
            let mut columns: Vec<SqliteColumnFingerprint> = table
                .columns
                .iter()
                .map(|c| SqliteColumnFingerprint {
                    name: c.name.clone(),
                    type_affinity: c.type_affinity,
                    nullable: c.nullable,
                    primary_key: c.primary_key,
                    unique: c.unique,
                    default_expr: c.default_expr.as_deref().map(normalize_default_expr),
                })
                .collect();
            columns.sort_by(|a, b| a.name.cmp(&b.name));
            columns.dedup_by(|a, b| a.name == b.name);

            let mut foreign_keys: Vec<SqliteForeignKeyFingerprint> = table
                .foreign_keys
                .iter()
                .map(|fk| SqliteForeignKeyFingerprint {
                    from_cols: fk.from_cols.clone(),
                    ref_table: fk.ref_table.clone(),
                    ref_cols: fk.ref_cols.clone(),
                    on_delete: fk.on_delete,
                    on_update: fk.on_update,
                })
                .collect();
            foreign_keys.sort_by(|a, b| fk_sort_key(a).cmp(&fk_sort_key(b)));
            foreign_keys.dedup();

            let mut indexes: Vec<SqliteIndexFingerprint> = table
                .indexes
                .iter()
                .map(|idx| SqliteIndexFingerprint {
                    name: idx.name.clone(),
                    table: idx.table.clone(),
                    cols: idx.cols.clone(),
                    is_unique: idx.is_unique,
                    is_partial: idx.is_partial,
                })
                .collect();
            indexes.sort_by(|a, b| a.name.cmp(&b.name));
            indexes.dedup_by(|a, b| a.name == b.name);

            SqliteTableFingerprint {
                name: table.name.clone(),
                columns,
                foreign_keys,
                indexes,
                without_rowid: table.without_rowid,
                strict: table.strict,
            }
        })
        .collect();
    tables.sort_by(|a, b| a.name.cmp(&b.name));
    tables.dedup_by(|a, b| a.name == b.name);

    let ledger = doc.ledger.as_ref().map(|l| SqliteLedgerFingerprint {
        table_name: l.table_name.clone(),
        version_col: l.version_col.clone(),
        applied_at_col: l.applied_at_col.clone(),
        versions: l.versions.clone(),
    });
    let pragmas = doc.pragmas.as_ref().map(|p| SqlitePragmaFingerprint {
        journal_mode: p.journal_mode,
        synchronous: p.synchronous,
        foreign_keys_on: p.foreign_keys_on,
        busy_timeout_min_ms: p.busy_timeout_min_ms,
    });

    SqliteContractFingerprint {
        version: doc.fingerprint_version,
        tables,
        ledger,
        pragmas,
    }
}

fn fk_sort_key(fk: &SqliteForeignKeyFingerprint) -> (&str, &[String], &[String], u64, u64) {
    (
        &fk.ref_table,
        &fk.from_cols,
        &fk.ref_cols,
        model_fk_action_rank(fk.on_delete.to_model()),
        model_fk_action_rank(fk.on_update.to_model()),
    )
}

fn normalize_default_expr(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Compute the deterministic lowercase hex SHA-256 digest of a canonical
/// [`SqliteContractFingerprint`].
#[must_use]
pub fn sqlite_fingerprint_sha256(fp: &SqliteContractFingerprint) -> String {
    let json = serde_json::to_vec(fp).expect("SqliteContractFingerprint serializes to JSON");
    sha256_hex(&json)
}

/// Diff two canonical [`SqliteContractFingerprint`]s deterministically, using
/// the exact same rules and ordering as [`model_diff_sqlite_fingerprints`].
#[must_use]
pub fn diff_sqlite_fingerprints(
    from: &SqliteContractFingerprint,
    to: &SqliteContractFingerprint,
) -> Vec<SqliteDelta> {
    let interner = SqliteInterner::from_fingerprints(&[from, to], &[]);
    let model_from = model_sqlite_fingerprint(&interner.encode_fingerprint(from));
    let model_to = model_sqlite_fingerprint(&interner.encode_fingerprint(to));
    model_diff_sqlite_fingerprints(&model_from, &model_to)
        .into_iter()
        .map(|d| SqliteDelta {
            class: d.delta_class,
            target: match d.target {
                super::model::ModelSqliteDeltaTarget::Table(id) => SqliteDeltaTarget::Table {
                    table: interner.decode(id),
                },
                super::model::ModelSqliteDeltaTarget::Column(t, c) => SqliteDeltaTarget::Column {
                    table: interner.decode(t),
                    column: interner.decode(c),
                },
                super::model::ModelSqliteDeltaTarget::ForeignKey(t, r) => {
                    SqliteDeltaTarget::ForeignKey {
                        table: interner.decode(t),
                        ref_table: interner.decode(r),
                    }
                }
                super::model::ModelSqliteDeltaTarget::Index(t, i) => SqliteDeltaTarget::Index {
                    table: interner.decode(t),
                    index: interner.decode(i),
                },
                super::model::ModelSqliteDeltaTarget::MigrationLedger => {
                    SqliteDeltaTarget::MigrationLedger
                }
                super::model::ModelSqliteDeltaTarget::Pragma => SqliteDeltaTarget::Pragma,
            },
        })
        .collect()
}

/// Order-preserving lexicographical string interner mapping strings to 1-based
/// `u64` IDs (`0` reserved as the model's fallback sentinel).
#[derive(Debug, Clone)]
pub(crate) struct SqliteInterner {
    to_id: BTreeMap<String, u64>,
    to_str: Vec<String>,
}

impl SqliteInterner {
    pub(crate) fn from_fingerprints(
        fps: &[&SqliteContractFingerprint],
        extra_strings: &[&str],
    ) -> Self {
        let mut set: BTreeSet<String> = BTreeSet::new();
        for fp in fps {
            for table in &fp.tables {
                set.insert(table.name.clone());
                for col in &table.columns {
                    set.insert(col.name.clone());
                    if let Some(dflt) = &col.default_expr {
                        set.insert(dflt.clone());
                    }
                }
                for fk in &table.foreign_keys {
                    set.insert(fk.ref_table.clone());
                    for c in &fk.from_cols {
                        set.insert(c.clone());
                    }
                    for c in &fk.ref_cols {
                        set.insert(c.clone());
                    }
                }
                for idx in &table.indexes {
                    set.insert(idx.name.clone());
                    set.insert(idx.table.clone());
                    for c in &idx.cols {
                        set.insert(c.clone());
                    }
                }
            }
            if let Some(ledger) = &fp.ledger {
                set.insert(ledger.table_name.clone());
                set.insert(ledger.version_col.clone());
                if let Some(a) = &ledger.applied_at_col {
                    set.insert(a.clone());
                }
                for v in &ledger.versions {
                    set.insert(v.clone());
                }
            }
        }
        for s in extra_strings {
            set.insert((*s).to_owned());
        }
        let mut to_id = BTreeMap::new();
        let mut to_str = Vec::with_capacity(set.len() + 1);
        to_str.push(String::new()); // slot 0 reserved
        for (i, s) in set.into_iter().enumerate() {
            let id = (i + 1) as u64;
            to_id.insert(s.clone(), id);
            to_str.push(s);
        }
        Self { to_id, to_str }
    }

    pub(crate) fn from_ledgers(ledgers: &[&SqliteMigrationLedgerDoc]) -> Self {
        let mut set: BTreeSet<String> = BTreeSet::new();
        for l in ledgers {
            set.insert(l.table_name.clone());
            set.insert(l.version_col.clone());
            if let Some(a) = &l.applied_at_col {
                set.insert(a.clone());
            }
            for v in &l.versions {
                set.insert(v.clone());
            }
        }
        let mut to_id = BTreeMap::new();
        let mut to_str = Vec::with_capacity(set.len() + 1);
        to_str.push(String::new());
        for (i, s) in set.into_iter().enumerate() {
            let id = (i + 1) as u64;
            to_id.insert(s.clone(), id);
            to_str.push(s);
        }
        Self { to_id, to_str }
    }

    pub(crate) fn encode(&self, s: &str) -> u64 {
        self.to_id.get(s).copied().unwrap_or(0)
    }

    pub(crate) fn decode(&self, id: u64) -> String {
        self.to_str.get(id as usize).cloned().unwrap_or_default()
    }

    pub(crate) fn encode_ledger(
        &self,
        ledger: &SqliteMigrationLedgerDoc,
    ) -> ModelMigrationLedgerSpec {
        ModelMigrationLedgerSpec {
            table_name: self.encode(&ledger.table_name),
            version_col: self.encode(&ledger.version_col),
            applied_at_col: ledger.applied_at_col.as_deref().map(|a| self.encode(a)),
            versions: ledger.versions.iter().map(|v| self.encode(v)).collect(),
        }
    }

    pub(crate) fn encode_ledger_fp(
        &self,
        ledger: &SqliteLedgerFingerprint,
    ) -> ModelMigrationLedgerSpec {
        ModelMigrationLedgerSpec {
            table_name: self.encode(&ledger.table_name),
            version_col: self.encode(&ledger.version_col),
            applied_at_col: ledger.applied_at_col.as_deref().map(|a| self.encode(a)),
            versions: ledger.versions.iter().map(|v| self.encode(v)).collect(),
        }
    }

    pub(crate) fn encode_fingerprint(
        &self,
        fp: &SqliteContractFingerprint,
    ) -> ModelSqliteContractSpec {
        let tables = fp
            .tables
            .iter()
            .map(|t| ModelTableSpec {
                name: self.encode(&t.name),
                columns: t
                    .columns
                    .iter()
                    .map(|c| ModelColumnSpec {
                        name: self.encode(&c.name),
                        type_affinity: c.type_affinity.to_model(),
                        nullable: c.nullable,
                        primary_key: c.primary_key,
                        unique: c.unique,
                        has_default: c.default_expr.is_some(),
                        default_tag: c.default_expr.as_deref().map(|d| self.encode(d)),
                    })
                    .collect(),
                foreign_keys: t
                    .foreign_keys
                    .iter()
                    .map(|fk| ModelForeignKeySpec {
                        from_cols: fk.from_cols.iter().map(|c| self.encode(c)).collect(),
                        ref_table: self.encode(&fk.ref_table),
                        ref_cols: fk.ref_cols.iter().map(|c| self.encode(c)).collect(),
                        on_delete: fk.on_delete.to_model(),
                        on_update: fk.on_update.to_model(),
                    })
                    .collect(),
                indexes: t
                    .indexes
                    .iter()
                    .map(|idx| ModelIndexSpec {
                        name: self.encode(&idx.name),
                        table: self.encode(&idx.table),
                        cols: idx.cols.iter().map(|c| self.encode(c)).collect(),
                        is_unique: idx.is_unique,
                        is_partial: idx.is_partial,
                    })
                    .collect(),
                without_rowid: t.without_rowid,
                strict: t.strict,
            })
            .collect();

        let ledger = fp.ledger.as_ref().map(|l| self.encode_ledger_fp(l));
        let pragmas = fp.pragmas.as_ref().map(|p| ModelPragmaSpec {
            journal_mode: p.journal_mode.to_model(),
            synchronous: p.synchronous.to_model(),
            foreign_keys_on: p.foreign_keys_on,
            busy_timeout_min_ms: p.busy_timeout_min_ms,
        });

        ModelSqliteContractSpec {
            version: fp.version,
            tables,
            ledger,
            pragmas,
        }
    }
}

/// Helper converting a [`SqlitePragmaDoc`] to [`ModelPragmaSpec`].
#[must_use]
pub(crate) const fn pragma_doc_to_model(doc: &SqlitePragmaDoc) -> ModelPragmaSpec {
    ModelPragmaSpec {
        journal_mode: doc.journal_mode.to_model(),
        synchronous: doc.synchronous.to_model(),
        foreign_keys_on: doc.foreign_keys_on,
        busy_timeout_min_ms: doc.busy_timeout_min_ms,
    }
}
