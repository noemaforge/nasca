//! Read-only SQLite database introspection via bundled `rusqlite` (issue #221).
//!
//! Note on connection-scoped PRAGMAs:
//! - `PRAGMA journal_mode` is persisted in the database file header and
//!   faithfully observed on a read-only connection.
//! - `PRAGMA synchronous`, `PRAGMA foreign_keys`, and `PRAGMA busy_timeout`
//!   are connection-scoped in SQLite. Opening a fresh `rusqlite` connection
//!   reports SQLite's connection defaults rather than the settings used by an
//!   external application's own connection.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::config::DbConfig;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::core::sqlite_contract::{
    SQLITE_CONTRACT_VERSION, SqliteColumnDoc, SqliteContractDoc, SqliteFkAction,
    SqliteForeignKeyDoc, SqliteIndexDoc, SqliteJournalMode, SqliteMigrationLedgerDoc,
    SqliteObservedPragmas, SqlitePragmaDoc, SqliteSynchronousMode, SqliteTableDoc,
    SqliteTypeAffinity, parse_index_partial_from_create_sql, parse_table_options_from_create_sql,
};

use super::runner::SqliteProbeError;

/// Optional ledger configuration when inspecting a database file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SqliteLedgerConfig {
    pub table_name: Option<String>,
    pub version_col: Option<String>,
    pub applied_at_col: Option<String>,
}

/// Complete read-only inspection snapshot of a single SQLite database file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteInspection {
    pub tables: Vec<SqliteTableDoc>,
    pub observed_pragmas: SqliteObservedPragmas,
    pub integrity_ok: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub integrity_messages: Vec<String>,
    pub foreign_key_check_ok: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub foreign_key_violations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<SqliteMigrationLedgerDoc>,
}

impl SqliteInspection {
    /// Materialize this live inspection into a [`SqliteContractDoc`] suitable
    /// for canonical fingerprinting and diffing.
    #[must_use]
    pub fn to_contract_doc(
        &self,
        name: &str,
        fingerprint_version: u64,
        pragmas: Option<&SqlitePragmaDoc>,
    ) -> SqliteContractDoc {
        SqliteContractDoc {
            version: SQLITE_CONTRACT_VERSION.to_owned(),
            fingerprint_version,
            name: name.to_owned(),
            tables: self.tables.clone(),
            ledger: self.ledger.clone(),
            pragmas: pragmas.cloned(),
        }
    }
}

/// Rows captured from executing a read-only SQL query against a database.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SqliteQueryRows {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<JsonValue>>,
}

/// Safely quote a SQLite identifier using double-quote escaping (`""`),
/// rejecting empty names or embedded NUL bytes.
pub fn quote_sqlite_ident(ident: &str) -> Result<String, SqliteProbeError> {
    if ident.is_empty() || ident.contains('\0') {
        return Err(SqliteProbeError::InvalidIdentifier(ident.to_owned()));
    }
    Ok(format!("\"{}\"", ident.replace('"', "\"\"")))
}

/// Open `db_path` strictly read-only (`SQLITE_OPEN_READ_ONLY`) and introspect
/// schema, options (`STRICT`/`WITHOUT ROWID`/partial indexes), PRAGMAs,
/// `integrity_check`, `foreign_key_check`, and migration ledger rows.
pub fn inspect_database(
    db_path: &Path,
    ledger_cfg: &SqliteLedgerConfig,
) -> Result<SqliteInspection, SqliteProbeError> {
    if !db_path.is_file() {
        return Err(SqliteProbeError::MissingDatabase(db_path.to_path_buf()));
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn =
        Connection::open_with_flags(db_path, flags).map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?;

    let observed_pragmas = read_pragmas(&conn, db_path)?;
    let (integrity_ok, integrity_messages) = read_integrity_check(&conn, db_path)?;
    let (foreign_key_check_ok, foreign_key_violations) = read_foreign_key_check(&conn, db_path)?;

    let table_defs = read_master_entries(&conn, db_path, "table")?;
    let index_sql_map: BTreeMap<String, String> = read_master_entries(&conn, db_path, "index")?
        .into_iter()
        .map(|(name, sql)| (name.to_ascii_lowercase(), sql))
        .collect();

    let mut tables = Vec::with_capacity(table_defs.len());
    for (table_name, create_sql) in &table_defs {
        let (without_rowid, strict) = parse_table_options_from_create_sql(create_sql);
        let columns = read_table_columns(&conn, db_path, table_name)?;
        let foreign_keys = read_table_foreign_keys(&conn, db_path, table_name)?;
        let indexes = read_table_indexes(&conn, db_path, table_name, &index_sql_map)?;
        tables.push(SqliteTableDoc {
            name: table_name.clone(),
            columns,
            foreign_keys,
            indexes,
            without_rowid,
            strict,
            citations: Vec::new(),
        });
    }

    let ledger = read_migration_ledger(&conn, db_path, &tables, ledger_cfg)?;

    Ok(SqliteInspection {
        tables,
        observed_pragmas,
        integrity_ok,
        integrity_messages,
        foreign_key_check_ok,
        foreign_key_violations,
        ledger,
    })
}

/// Execute a single read-only SQL query (`SELECT`/`WITH`/`VALUES`/`EXPLAIN`)
/// against `db_path` with `SQLITE_DBCONFIG_DEFENSIVE` enabled and return typed
/// JSON rows. Rejects multi-statement strings, `ATTACH`/`DETACH`/`PRAGMA`, and
/// non-readonly statements via `Statement::readonly()`.
pub fn query_rows(db_path: &Path, sql: &str) -> Result<SqliteQueryRows, SqliteProbeError> {
    validate_readonly_query(sql)?;
    if !db_path.is_file() {
        return Err(SqliteProbeError::MissingDatabase(db_path.to_path_buf()));
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn =
        Connection::open_with_flags(db_path, flags).map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?;
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true);
    let mut stmt = conn.prepare(sql).map_err(|err| SqliteProbeError::Sqlite {
        path: db_path.to_path_buf(),
        message: format!("query prepare failed: {err}"),
    })?;
    if !stmt.readonly() {
        return Err(SqliteProbeError::InvalidPlan(
            "query must be strictly read-only (Statement::readonly() returned false)".to_owned(),
        ));
    }
    let columns: Vec<String> = stmt.column_names().map(ToOwned::to_owned).collect();
    let col_count = columns.len();
    let mut rows_out = Vec::new();
    let mut rows = stmt.query([]).map_err(|err| SqliteProbeError::Sqlite {
        path: db_path.to_path_buf(),
        message: format!("query execution failed: {err}"),
    })?;
    while let Some(row) = rows.next().map_err(|err| SqliteProbeError::Sqlite {
        path: db_path.to_path_buf(),
        message: format!("query row fetch failed: {err}"),
    })? {
        let mut vals = Vec::with_capacity(col_count);
        for i in 0..col_count {
            let v = row.get_ref(i).map_err(|err| SqliteProbeError::Sqlite {
                path: db_path.to_path_buf(),
                message: format!("query value decode failed: {err}"),
            })?;
            vals.push(value_ref_to_json(v));
        }
        rows_out.push(vals);
    }
    Ok(SqliteQueryRows {
        columns,
        rows: rows_out,
    })
}

fn validate_readonly_query(sql: &str) -> Result<(), SqliteProbeError> {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return Err(SqliteProbeError::InvalidPlan(
            "query SQL must not be empty".to_owned(),
        ));
    }
    // Reject multiple statements separated by `;` outside quotes/comments.
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    let mut seen_semi = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'\'' || b == b'"' || b == b'`' {
            let q = b;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == q {
                    if i + 1 < bytes.len() && bytes[i + 1] == q {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b';' {
            seen_semi = true;
            i += 1;
            continue;
        }
        if seen_semi && !b.is_ascii_whitespace() {
            return Err(SqliteProbeError::InvalidPlan(
                "query SQL must contain a single statement".to_owned(),
            ));
        }
        i += 1;
    }

    let first_word: String = trimmed
        .trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '(')
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_ascii_uppercase();
    if !matches!(
        first_word.as_str(),
        "SELECT" | "WITH" | "VALUES" | "EXPLAIN"
    ) {
        return Err(SqliteProbeError::InvalidPlan(format!(
            "query must start with SELECT, WITH, VALUES, or EXPLAIN (got {first_word:?})"
        )));
    }
    Ok(())
}

fn value_ref_to_json(value: ValueRef<'_>) -> JsonValue {
    match value {
        ValueRef::Null => JsonValue::Null,
        ValueRef::Integer(i) => JsonValue::from(i),
        ValueRef::Real(f) => serde_json::Number::from_f64(f)
            .map_or_else(|| JsonValue::String(f.to_string()), JsonValue::Number),
        ValueRef::Text(bytes) => JsonValue::String(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => {
            let mut hex = String::with_capacity(bytes.len() * 2);
            for b in bytes {
                use std::fmt::Write as _;
                let _ = write!(&mut hex, "{b:02x}");
            }
            serde_json::json!({ "blob_hex": hex })
        }
    }
}

fn read_pragmas(
    conn: &Connection,
    db_path: &Path,
) -> Result<SqliteObservedPragmas, SqliteProbeError> {
    let jm_raw: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: format!("PRAGMA journal_mode failed: {err}"),
        })?;
    let sync_raw: i64 = conn
        .query_row("PRAGMA synchronous", [], |r| r.get(0))
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: format!("PRAGMA synchronous failed: {err}"),
        })?;
    let fk_raw: i64 = conn
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: format!("PRAGMA foreign_keys failed: {err}"),
        })?;
    let busy_raw: i64 = conn
        .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: format!("PRAGMA busy_timeout failed: {err}"),
        })?;

    Ok(SqliteObservedPragmas {
        journal_mode: SqliteJournalMode::parse(&jm_raw).unwrap_or(SqliteJournalMode::Delete),
        synchronous: SqliteSynchronousMode::parse(&sync_raw.to_string())
            .unwrap_or(SqliteSynchronousMode::Full),
        foreign_keys_on: fk_raw != 0,
        busy_timeout_ms: busy_raw.max(0) as u64,
    })
}

fn read_integrity_check(
    conn: &Connection,
    db_path: &Path,
) -> Result<(bool, Vec<String>), SqliteProbeError> {
    let mut stmt =
        conn.prepare("PRAGMA integrity_check")
            .map_err(|err| SqliteProbeError::Sqlite {
                path: db_path.to_path_buf(),
                message: format!("PRAGMA integrity_check failed: {err}"),
            })?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: format!("PRAGMA integrity_check query failed: {err}"),
        })?;
    let mut messages = Vec::new();
    for row in rows {
        messages.push(row.map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?);
    }
    let ok = messages.len() == 1 && messages[0].eq_ignore_ascii_case("ok");
    Ok((ok, messages))
}

fn read_foreign_key_check(
    conn: &Connection,
    db_path: &Path,
) -> Result<(bool, Vec<String>), SqliteProbeError> {
    let mut stmt =
        conn.prepare("PRAGMA foreign_key_check")
            .map_err(|err| SqliteProbeError::Sqlite {
                path: db_path.to_path_buf(),
                message: format!("PRAGMA foreign_key_check failed: {err}"),
            })?;
    let rows = stmt
        .query_map([], |r| {
            let table: String = r.get(0)?;
            let rowid: i64 = r.get(1).unwrap_or(-1);
            let parent: String = r.get(2)?;
            let fkid: i64 = r.get(3)?;
            Ok(format!(
                "table={table} rowid={rowid} parent={parent} fkid={fkid}"
            ))
        })
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: format!("PRAGMA foreign_key_check query failed: {err}"),
        })?;
    let mut violations = Vec::new();
    for row in rows {
        violations.push(row.map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?);
    }
    Ok((violations.is_empty(), violations))
}

fn read_master_entries(
    conn: &Connection,
    db_path: &Path,
    entry_type: &str,
) -> Result<Vec<(String, String)>, SqliteProbeError> {
    let mut stmt = conn
        .prepare(
            "SELECT name, COALESCE(sql, '') FROM sqlite_master \
             WHERE type = ?1 AND name NOT LIKE 'sqlite_%' \
             ORDER BY name",
        )
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?;
    let rows = stmt
        .query_map([entry_type], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?);
    }
    Ok(out)
}

fn read_table_columns(
    conn: &Connection,
    db_path: &Path,
    table_name: &str,
) -> Result<Vec<SqliteColumnDoc>, SqliteProbeError> {
    let quoted = quote_sqlite_ident(table_name)?;
    let sql = format!("PRAGMA table_info({quoted})");
    let mut stmt = conn.prepare(&sql).map_err(|err| SqliteProbeError::Sqlite {
        path: db_path.to_path_buf(),
        message: err.to_string(),
    })?;
    let rows = stmt
        .query_map([], |r| {
            let name: String = r.get(1)?;
            let decl_type: String = r.get(2)?;
            let notnull: i64 = r.get(3)?;
            let dflt_value: Option<String> = r.get(4)?;
            let pk: i64 = r.get(5)?;
            Ok((name, decl_type, notnull, dflt_value, pk))
        })
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?;

    let mut cols = Vec::new();
    for row in rows {
        let (name, decl_type, notnull, dflt_value, pk) =
            row.map_err(|err| SqliteProbeError::Sqlite {
                path: db_path.to_path_buf(),
                message: err.to_string(),
            })?;
        let declared_type = if decl_type.trim().is_empty() {
            None
        } else {
            Some(decl_type.trim().to_owned())
        };
        let type_affinity = declared_type.as_deref().map_or(
            SqliteTypeAffinity::Blob,
            SqliteTypeAffinity::from_declared_type,
        );
        cols.push(SqliteColumnDoc {
            name,
            declared_type,
            type_affinity,
            nullable: notnull == 0,
            primary_key: pk > 0,
            unique: false, // Filled in below from single-column UNIQUE indexes.
            default_expr: dflt_value.map(|v| v.trim().to_owned()),
            citations: Vec::new(),
        });
    }

    // Mark single-column unique constraints inferred from PRAGMA index_list.
    let single_unique = read_single_column_unique_names(conn, db_path, table_name)?;
    for col in &mut cols {
        if single_unique
            .iter()
            .any(|u| u.eq_ignore_ascii_case(&col.name))
        {
            col.unique = true;
        }
    }
    Ok(cols)
}

fn read_single_column_unique_names(
    conn: &Connection,
    db_path: &Path,
    table_name: &str,
) -> Result<Vec<String>, SqliteProbeError> {
    let quoted = quote_sqlite_ident(table_name)?;
    let list_sql = format!("PRAGMA index_list({quoted})");
    let mut stmt = conn
        .prepare(&list_sql)
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?;
    let rows = stmt
        .query_map([], |r| {
            let name: String = r.get(1)?;
            let is_unique: i64 = r.get(2)?;
            let origin: String = r.get(3).unwrap_or_default();
            let partial: i64 = r.get(4).unwrap_or(0);
            Ok((name, is_unique != 0, origin, partial != 0))
        })
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?;
    let mut out = Vec::new();
    for row in rows {
        let (idx_name, is_unique, origin, is_partial) =
            row.map_err(|err| SqliteProbeError::Sqlite {
                path: db_path.to_path_buf(),
                message: err.to_string(),
            })?;
        if is_unique && origin == "u" && !is_partial {
            let cols = read_index_columns(conn, db_path, &idx_name)?;
            if cols.len() == 1 {
                out.push(cols[0].clone());
            }
        }
    }
    Ok(out)
}

fn read_table_foreign_keys(
    conn: &Connection,
    db_path: &Path,
    table_name: &str,
) -> Result<Vec<SqliteForeignKeyDoc>, SqliteProbeError> {
    let quoted = quote_sqlite_ident(table_name)?;
    let sql = format!("PRAGMA foreign_key_list({quoted})");
    let mut stmt = conn.prepare(&sql).map_err(|err| SqliteProbeError::Sqlite {
        path: db_path.to_path_buf(),
        message: err.to_string(),
    })?;
    let rows = stmt
        .query_map([], |r| {
            let id: i64 = r.get(0)?;
            let seq: i64 = r.get(1)?;
            let ref_table: String = r.get(2)?;
            let from_col: String = r.get(3)?;
            let to_col: Option<String> = r.get(4)?;
            let on_update: String = r.get(5)?;
            let on_delete: String = r.get(6)?;
            Ok((id, seq, ref_table, from_col, to_col, on_update, on_delete))
        })
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?;

    type FkGroup = (
        String,
        Vec<(i64, String, Option<String>)>,
        SqliteFkAction,
        SqliteFkAction,
    );
    let mut grouped: BTreeMap<i64, FkGroup> = BTreeMap::new();
    for row in rows {
        let (id, seq, ref_table, from_col, to_col, on_update_raw, on_delete_raw) =
            row.map_err(|err| SqliteProbeError::Sqlite {
                path: db_path.to_path_buf(),
                message: err.to_string(),
            })?;
        let on_update = SqliteFkAction::parse(&on_update_raw).unwrap_or(SqliteFkAction::NoAction);
        let on_delete = SqliteFkAction::parse(&on_delete_raw).unwrap_or(SqliteFkAction::NoAction);
        let entry = grouped
            .entry(id)
            .or_insert_with(|| (ref_table, Vec::new(), on_delete, on_update));
        entry.1.push((seq, from_col, to_col));
    }

    let mut fks = Vec::with_capacity(grouped.len());
    for (_, (ref_table, mut cols, on_delete, on_update)) in grouped {
        cols.sort_by_key(|(seq, _, _)| *seq);
        let from_cols: Vec<String> = cols.iter().map(|(_, f, _)| f.clone()).collect();
        let ref_cols: Vec<String> = cols.iter().filter_map(|(_, _, t)| t.clone()).collect();
        fks.push(SqliteForeignKeyDoc {
            from_cols,
            ref_table,
            ref_cols,
            on_delete,
            on_update,
            citations: Vec::new(),
        });
    }
    Ok(fks)
}

fn read_table_indexes(
    conn: &Connection,
    db_path: &Path,
    table_name: &str,
    index_sql_map: &BTreeMap<String, String>,
) -> Result<Vec<SqliteIndexDoc>, SqliteProbeError> {
    let quoted = quote_sqlite_ident(table_name)?;
    let sql = format!("PRAGMA index_list({quoted})");
    let mut stmt = conn.prepare(&sql).map_err(|err| SqliteProbeError::Sqlite {
        path: db_path.to_path_buf(),
        message: err.to_string(),
    })?;
    let rows = stmt
        .query_map([], |r| {
            let name: String = r.get(1)?;
            let is_unique: i64 = r.get(2)?;
            let origin: String = r.get(3).unwrap_or_default();
            let partial: i64 = r.get(4).unwrap_or(0);
            Ok((name, is_unique != 0, origin, partial != 0))
        })
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?;

    let mut indexes = Vec::new();
    for row in rows {
        let (idx_name, is_unique, origin, pragma_partial) =
            row.map_err(|err| SqliteProbeError::Sqlite {
                path: db_path.to_path_buf(),
                message: err.to_string(),
            })?;
        // Only record explicit CREATE [UNIQUE] INDEX entries (origin == "c");
        // internal sqlite_autoindex_* entries are already reflected in column PK/UNIQUE flags.
        if origin != "c" || idx_name.starts_with("sqlite_") {
            continue;
        }
        let cols = read_index_columns(conn, db_path, &idx_name)?;
        let (sql_partial, where_clause) = index_sql_map
            .get(&idx_name.to_ascii_lowercase())
            .map_or((false, None), |s| parse_index_partial_from_create_sql(s));
        indexes.push(SqliteIndexDoc {
            name: idx_name,
            table: table_name.to_owned(),
            cols,
            is_unique,
            is_partial: pragma_partial || sql_partial,
            where_clause,
            citations: Vec::new(),
        });
    }
    Ok(indexes)
}

fn read_index_columns(
    conn: &Connection,
    db_path: &Path,
    index_name: &str,
) -> Result<Vec<String>, SqliteProbeError> {
    let quoted = quote_sqlite_ident(index_name)?;
    let sql = format!("PRAGMA index_info({quoted})");
    let mut stmt = conn.prepare(&sql).map_err(|err| SqliteProbeError::Sqlite {
        path: db_path.to_path_buf(),
        message: err.to_string(),
    })?;
    let rows = stmt
        .query_map([], |r| {
            let seqno: i64 = r.get(0)?;
            let name: Option<String> = r.get(2)?;
            Ok((seqno, name.unwrap_or_else(|| "<expr>".to_owned())))
        })
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?;
    let mut cols = Vec::new();
    for row in rows {
        cols.push(row.map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?);
    }
    cols.sort_by_key(|(seq, _)| *seq);
    Ok(cols.into_iter().map(|(_, name)| name).collect())
}

fn read_migration_ledger(
    conn: &Connection,
    db_path: &Path,
    tables: &[SqliteTableDoc],
    cfg: &SqliteLedgerConfig,
) -> Result<Option<SqliteMigrationLedgerDoc>, SqliteProbeError> {
    let target_table = if let Some(explicit) = &cfg.table_name {
        tables
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(explicit))
    } else {
        tables.iter().find(|t| {
            let lower = t.name.to_ascii_lowercase();
            lower == "schema_migrations" || lower.ends_with("_schema_migrations")
        })
    };
    let Some(table) = target_table else {
        return Ok(None);
    };

    let version_col = cfg
        .version_col
        .clone()
        .or_else(|| {
            table
                .columns
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case("version"))
                .map(|c| c.name.clone())
        })
        .or_else(|| table.columns.first().map(|c| c.name.clone()));
    let Some(version_col) = version_col else {
        return Ok(None);
    };
    let applied_at_col = cfg.applied_at_col.clone().or_else(|| {
        table
            .columns
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case("applied_at"))
            .map(|c| c.name.clone())
    });

    let qt = quote_sqlite_ident(&table.name)?;
    let qv = quote_sqlite_ident(&version_col)?;
    let sql = format!("SELECT CAST({qv} AS TEXT) FROM {qt} ORDER BY {qv}");
    let mut stmt = conn.prepare(&sql).map_err(|err| SqliteProbeError::Sqlite {
        path: db_path.to_path_buf(),
        message: format!("migration ledger query failed: {err}"),
    })?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: format!("migration ledger fetch failed: {err}"),
        })?;
    let mut versions = Vec::new();
    for row in rows {
        versions.push(row.map_err(|err| SqliteProbeError::Sqlite {
            path: db_path.to_path_buf(),
            message: err.to_string(),
        })?);
    }

    Ok(Some(SqliteMigrationLedgerDoc {
        table_name: table.name.clone(),
        version_col,
        applied_at_col,
        versions,
        citations: Vec::new(),
    }))
}
