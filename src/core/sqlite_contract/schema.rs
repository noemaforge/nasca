//! Concrete serde types for SQLite / SQL schema and migration contracts
//! (issue #221).

use crate::core::fragment::Citation;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use super::model::{
    ModelFkAction, ModelJournalMode, ModelLedgerMatchMode, ModelSynchronousMode, ModelTypeAffinity,
};

/// Current concrete SQLite contract JSON document version.
pub const SQLITE_CONTRACT_VERSION: &str = "1.0";

/// Current canonical SQLite fingerprint schema version.
pub const SQLITE_FINGERPRINT_VERSION: u64 = 1;

const fn default_fingerprint_version() -> u64 {
    SQLITE_FINGERPRINT_VERSION
}

/// SQLite column type affinity (https://www.sqlite.org/datatype3.html#type_affinity).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SqliteTypeAffinity {
    Integer,
    Text,
    Real,
    Blob,
    Numeric,
}

impl SqliteTypeAffinity {
    /// Stable lowercase spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Integer => "integer",
            Self::Text => "text",
            Self::Real => "real",
            Self::Blob => "blob",
            Self::Numeric => "numeric",
        }
    }

    /// Convert to the abstract Lean-mirrored enum.
    #[must_use]
    pub const fn to_model(self) -> ModelTypeAffinity {
        match self {
            Self::Integer => ModelTypeAffinity::Integer,
            Self::Text => ModelTypeAffinity::Text,
            Self::Real => ModelTypeAffinity::Real,
            Self::Blob => ModelTypeAffinity::Blob,
            Self::Numeric => ModelTypeAffinity::Numeric,
        }
    }

    /// Determine SQLite type affinity from a declared column type string using
    /// the standard 5-step SQLite affinity determination rules.
    #[must_use]
    pub fn from_declared_type(declared: &str) -> Self {
        let upper = declared.trim().to_ascii_uppercase();
        if upper.is_empty() {
            return Self::Blob;
        }
        if upper.contains("INT") {
            return Self::Integer;
        }
        if upper.contains("CHAR") || upper.contains("CLOB") || upper.contains("TEXT") {
            return Self::Text;
        }
        if upper.contains("BLOB") {
            return Self::Blob;
        }
        if upper.contains("REAL") || upper.contains("FLOA") || upper.contains("DOUB") {
            return Self::Real;
        }
        Self::Numeric
    }
}

/// Foreign-key referential action (`ON DELETE` / `ON UPDATE`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SqliteFkAction {
    #[default]
    NoAction,
    Restrict,
    SetNull,
    SetDefault,
    Cascade,
}

impl SqliteFkAction {
    /// Stable lowercase spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoAction => "no_action",
            Self::Restrict => "restrict",
            Self::SetNull => "set_null",
            Self::SetDefault => "set_default",
            Self::Cascade => "cascade",
        }
    }

    /// Convert to the abstract Lean-mirrored enum.
    #[must_use]
    pub const fn to_model(self) -> ModelFkAction {
        match self {
            Self::NoAction => ModelFkAction::NoAction,
            Self::Restrict => ModelFkAction::Restrict,
            Self::SetNull => ModelFkAction::SetNull,
            Self::SetDefault => ModelFkAction::SetDefault,
            Self::Cascade => ModelFkAction::Cascade,
        }
    }

    /// Parse SQLite referential action spelling (case-insensitive, spaces or underscores).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let norm = raw
            .trim()
            .to_ascii_uppercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        match norm.as_str() {
            "NO ACTION" | "NO_ACTION" => Some(Self::NoAction),
            "RESTRICT" => Some(Self::Restrict),
            "SET NULL" | "SET_NULL" => Some(Self::SetNull),
            "SET DEFAULT" | "SET_DEFAULT" => Some(Self::SetDefault),
            "CASCADE" => Some(Self::Cascade),
            _ => None,
        }
    }
}

/// SQLite `PRAGMA journal_mode` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SqliteJournalMode {
    Delete,
    Truncate,
    Persist,
    Memory,
    Wal,
    Off,
}

impl SqliteJournalMode {
    /// Stable lowercase spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Delete => "delete",
            Self::Truncate => "truncate",
            Self::Persist => "persist",
            Self::Memory => "memory",
            Self::Wal => "wal",
            Self::Off => "off",
        }
    }

    /// Convert to the abstract Lean-mirrored enum.
    #[must_use]
    pub const fn to_model(self) -> ModelJournalMode {
        match self {
            Self::Delete => ModelJournalMode::Delete,
            Self::Truncate => ModelJournalMode::Truncate,
            Self::Persist => ModelJournalMode::Persist,
            Self::Memory => ModelJournalMode::Memory,
            Self::Wal => ModelJournalMode::Wal,
            Self::Off => ModelJournalMode::Off,
        }
    }

    /// Parse a SQLite `PRAGMA journal_mode` value (case-insensitive).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw
            .trim()
            .trim_matches(['\'', '"'])
            .to_ascii_uppercase()
            .as_str()
        {
            "DELETE" => Some(Self::Delete),
            "TRUNCATE" => Some(Self::Truncate),
            "PERSIST" => Some(Self::Persist),
            "MEMORY" => Some(Self::Memory),
            "WAL" => Some(Self::Wal),
            "OFF" => Some(Self::Off),
            _ => None,
        }
    }
}

/// SQLite `PRAGMA synchronous` durability mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SqliteSynchronousMode {
    Off,
    Normal,
    Full,
    Extra,
}

impl SqliteSynchronousMode {
    /// Stable lowercase spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Normal => "normal",
            Self::Full => "full",
            Self::Extra => "extra",
        }
    }

    /// Convert to the abstract Lean-mirrored enum.
    #[must_use]
    pub const fn to_model(self) -> ModelSynchronousMode {
        match self {
            Self::Off => ModelSynchronousMode::Off,
            Self::Normal => ModelSynchronousMode::Normal,
            Self::Full => ModelSynchronousMode::Full,
            Self::Extra => ModelSynchronousMode::Extra,
        }
    }

    /// Parse a SQLite `PRAGMA synchronous` value (name or numeric `0`..=`3`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw
            .trim()
            .trim_matches(['\'', '"'])
            .to_ascii_uppercase()
            .as_str()
        {
            "0" | "OFF" => Some(Self::Off),
            "1" | "NORMAL" => Some(Self::Normal),
            "2" | "FULL" => Some(Self::Full),
            "3" | "EXTRA" => Some(Self::Extra),
            _ => None,
        }
    }
}

/// Migration ledger version history matching mode.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SqliteLedgerMatchMode {
    /// Applied version lists must match identically.
    #[default]
    Exact,
    /// Expected versions must be a prefix of actual applied versions.
    #[serde(alias = "prefix")]
    PrefixMatch,
}

impl SqliteLedgerMatchMode {
    /// Stable wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::PrefixMatch => "prefix",
        }
    }

    /// Convert to the abstract Lean-mirrored enum.
    #[must_use]
    pub const fn to_model(self) -> ModelLedgerMatchMode {
        match self {
            Self::Exact => ModelLedgerMatchMode::Exact,
            Self::PrefixMatch => ModelLedgerMatchMode::PrefixMatch,
        }
    }

    /// Parse `exact` or `prefix` / `prefix_match`.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "exact" => Some(Self::Exact),
            "prefix" | "prefix_match" => Some(Self::PrefixMatch),
            _ => None,
        }
    }
}

/// Column definition inside a [`SqliteTableDoc`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteColumnDoc {
    /// Column name (unquoted).
    pub name: String,
    /// Raw declared SQL type, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_type: Option<String>,
    /// Derived or declared SQLite type affinity.
    pub type_affinity: SqliteTypeAffinity,
    /// Whether `NULL` values are permitted.
    #[serde(default = "default_true")]
    pub nullable: bool,
    /// Whether the column participates in the primary key.
    #[serde(default)]
    pub primary_key: bool,
    /// Whether the column carries a single-column `UNIQUE` constraint.
    #[serde(default)]
    pub unique: bool,
    /// Optional normalized `DEFAULT` expression.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_expr: Option<String>,
    /// Optional source/migration citations proving this column.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<Citation>,
}

/// Foreign key constraint inside a [`SqliteTableDoc`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteForeignKeyDoc {
    /// Ordered local referencing column names.
    pub from_cols: Vec<String>,
    /// Referenced target table name.
    pub ref_table: String,
    /// Ordered referenced column names (empty when omitted in SQL DDL).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ref_cols: Vec<String>,
    /// `ON DELETE` referential action.
    #[serde(default)]
    pub on_delete: SqliteFkAction,
    /// `ON UPDATE` referential action.
    #[serde(default)]
    pub on_update: SqliteFkAction,
    /// Optional source/migration citations proving this foreign key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<Citation>,
}

/// Index definition belonging to a [`SqliteTableDoc`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteIndexDoc {
    /// Index name.
    pub name: String,
    /// Owning table name.
    pub table: String,
    /// Ordered indexed column names (or normalized expressions).
    pub cols: Vec<String>,
    /// Whether the index enforces uniqueness.
    #[serde(default)]
    pub is_unique: bool,
    /// Whether the index has a partial `WHERE` filter.
    #[serde(default)]
    pub is_partial: bool,
    /// Optional normalized partial index `WHERE` predicate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub where_clause: Option<String>,
    /// Optional source/migration citations proving this index.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<Citation>,
}

/// Table definition inside a [`SqliteContractDoc`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteTableDoc {
    /// Table name.
    pub name: String,
    /// Table columns.
    #[serde(default)]
    pub columns: Vec<SqliteColumnDoc>,
    /// Foreign keys declared on the table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub foreign_keys: Vec<SqliteForeignKeyDoc>,
    /// Indexes defined on the table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub indexes: Vec<SqliteIndexDoc>,
    /// Whether the table is declared `WITHOUT ROWID`.
    #[serde(default)]
    pub without_rowid: bool,
    /// Whether the table is declared `STRICT`.
    #[serde(default)]
    pub strict: bool,
    /// Source/migration citations proving this table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<Citation>,
}

/// Migration ledger table and applied version history specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteMigrationLedgerDoc {
    /// Ledger table name (e.g. `keel_schema_migrations`).
    pub table_name: String,
    /// Column storing the applied migration version.
    pub version_col: String,
    /// Optional column storing the application timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_at_col: Option<String>,
    /// Ordered list of applied migration versions.
    #[serde(default)]
    pub versions: Vec<String>,
    /// Source/migration citations proving this ledger definition.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<Citation>,
}

/// Required SQLite runtime PRAGMA contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlitePragmaDoc {
    /// Required exact `PRAGMA journal_mode`.
    pub journal_mode: SqliteJournalMode,
    /// Minimum required `PRAGMA synchronous` durability mode.
    pub synchronous: SqliteSynchronousMode,
    /// Whether `PRAGMA foreign_keys = ON` is required.
    pub foreign_keys_on: bool,
    /// Minimum required `PRAGMA busy_timeout` in milliseconds.
    pub busy_timeout_min_ms: u64,
    /// Source/migration citations proving this PRAGMA configuration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<Citation>,
}

/// Observed runtime PRAGMA values probed from a live SQLite database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteObservedPragmas {
    /// Observed `PRAGMA journal_mode`.
    pub journal_mode: SqliteJournalMode,
    /// Observed `PRAGMA synchronous`.
    pub synchronous: SqliteSynchronousMode,
    /// Observed `PRAGMA foreign_keys` state.
    pub foreign_keys_on: bool,
    /// Observed `PRAGMA busy_timeout` in milliseconds.
    pub busy_timeout_ms: u64,
}

/// Top-level concrete SQLite schema and migration contract document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteContractDoc {
    /// Document format version (`"1.0"`).
    pub version: String,
    /// Fingerprint schema version for skew detection.
    #[serde(default = "default_fingerprint_version")]
    pub fingerprint_version: u64,
    /// Logical store / contract name.
    pub name: String,
    /// Declared tables.
    #[serde(default)]
    pub tables: Vec<SqliteTableDoc>,
    /// Optional migration ledger contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<SqliteMigrationLedgerDoc>,
    /// Optional runtime PRAGMA contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pragmas: Option<SqlitePragmaDoc>,
}

impl SqliteContractDoc {
    /// Validate basic structural invariants on this contract document.
    pub fn validate(&self) -> Result<(), String> {
        if self.version != SQLITE_CONTRACT_VERSION {
            return Err(format!(
                "unsupported sqlite contract version {:?} (expected {SQLITE_CONTRACT_VERSION:?})",
                self.version
            ));
        }
        if self.name.trim().is_empty() {
            return Err("sqlite contract name must not be empty".to_owned());
        }
        if self.fingerprint_version == 0 {
            return Err("sqlite contract fingerprint_version must be >= 1".to_owned());
        }
        let mut seen_tables = BTreeSet::new();
        for table in &self.tables {
            if table.name.trim().is_empty() {
                return Err("table name must not be empty".to_owned());
            }
            if !seen_tables.insert(table.name.to_ascii_lowercase()) {
                return Err(format!("duplicate table {:?}", table.name));
            }
            let mut seen_cols = BTreeSet::new();
            for col in &table.columns {
                if col.name.trim().is_empty() {
                    return Err(format!(
                        "column name in table {:?} must not be empty",
                        table.name
                    ));
                }
                if !seen_cols.insert(col.name.to_ascii_lowercase()) {
                    return Err(format!(
                        "duplicate column {:?} in table {:?}",
                        col.name, table.name
                    ));
                }
                for (i, c) in col.citations.iter().enumerate() {
                    c.validate_at(&format!(
                        "tables.{}.columns.{}.citations[{i}]",
                        table.name, col.name
                    ))
                    .map_err(|e| e.to_string())?;
                }
            }
            for (i, fk) in table.foreign_keys.iter().enumerate() {
                if fk.from_cols.is_empty() || fk.ref_table.trim().is_empty() {
                    return Err(format!(
                        "invalid foreign key #{i} on table {:?}",
                        table.name
                    ));
                }
                for (j, c) in fk.citations.iter().enumerate() {
                    c.validate_at(&format!(
                        "tables.{}.foreign_keys[{i}].citations[{j}]",
                        table.name
                    ))
                    .map_err(|e| e.to_string())?;
                }
            }
            for idx in &table.indexes {
                if idx.name.trim().is_empty() || idx.cols.is_empty() {
                    return Err(format!(
                        "invalid index {:?} on table {:?}",
                        idx.name, table.name
                    ));
                }
                for (j, c) in idx.citations.iter().enumerate() {
                    c.validate_at(&format!(
                        "tables.{}.indexes.{}.citations[{j}]",
                        table.name, idx.name
                    ))
                    .map_err(|e| e.to_string())?;
                }
            }
            for (i, c) in table.citations.iter().enumerate() {
                c.validate_at(&format!("tables.{}.citations[{i}]", table.name))
                    .map_err(|e| e.to_string())?;
            }
        }
        if let Some(ledger) = &self.ledger {
            if ledger.table_name.trim().is_empty() || ledger.version_col.trim().is_empty() {
                return Err(
                    "migration ledger table_name and version_col must not be empty".to_owned(),
                );
            }
            for (i, c) in ledger.citations.iter().enumerate() {
                c.validate_at(&format!("ledger.citations[{i}]"))
                    .map_err(|e| e.to_string())?;
            }
        }
        if let Some(pragmas) = &self.pragmas {
            for (i, c) in pragmas.citations.iter().enumerate() {
                c.validate_at(&format!("pragmas.citations[{i}]"))
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    /// Stable sorted list of element keys that require citation evidence.
    #[must_use]
    pub fn evidence_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        for table in &self.tables {
            keys.push(format!("table:{}", table.name));
            for col in &table.columns {
                if !col.citations.is_empty() {
                    keys.push(format!("column:{}.{}", table.name, col.name));
                }
            }
            for idx in &table.indexes {
                keys.push(format!("index:{}.{}", table.name, idx.name));
            }
            for fk in &table.foreign_keys {
                keys.push(format!(
                    "fk:{}({}).{}",
                    table.name,
                    fk.from_cols.join(","),
                    fk.ref_table
                ));
            }
        }
        if self.ledger.is_some() {
            keys.push("ledger".to_owned());
        }
        if self.pragmas.is_some() {
            keys.push("pragmas".to_owned());
        }
        keys.sort();
        keys.dedup();
        keys
    }
}

const fn default_true() -> bool {
    true
}
