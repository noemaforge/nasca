//! Deterministic per-table and per-store SQLite port briefs (JSON & Markdown).

use serde::{Deserialize, Serialize};

use super::fingerprint::{sqlite_contract_fingerprint, sqlite_fingerprint_sha256};
use super::schema::{SqliteContractDoc, SqliteMigrationLedgerDoc, SqlitePragmaDoc, SqliteTableDoc};

/// Manifest summarizing all generated SQLite port briefs for a contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlitePortBriefManifest {
    pub contract_name: String,
    pub contract_version: String,
    pub fingerprint_version: u64,
    pub fingerprint_sha256: String,
    pub tables: Vec<SqliteTableBrief>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<SqliteMigrationLedgerDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pragmas: Option<SqlitePragmaDoc>,
}

/// Deterministic brief summary for a single SQLite table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteTableBrief {
    pub name: String,
    pub slug: String,
    pub column_count: usize,
    pub foreign_key_count: usize,
    pub index_count: usize,
    pub without_rowid: bool,
    pub strict: bool,
    pub markdown: String,
}

/// Build deterministic port briefs for every table in `doc`, sorted by table name.
#[must_use]
pub fn build_sqlite_briefs(doc: &SqliteContractDoc) -> SqlitePortBriefManifest {
    let fp = sqlite_contract_fingerprint(doc);
    let sha = sqlite_fingerprint_sha256(&fp);

    let mut tables: Vec<&SqliteTableDoc> = doc.tables.iter().collect();
    tables.sort_by(|a, b| a.name.cmp(&b.name));

    let briefs = tables
        .into_iter()
        .map(|table| SqliteTableBrief {
            name: table.name.clone(),
            slug: slugify(&table.name),
            column_count: table.columns.len(),
            foreign_key_count: table.foreign_keys.len(),
            index_count: table.indexes.len(),
            without_rowid: table.without_rowid,
            strict: table.strict,
            markdown: render_sqlite_table_markdown(table),
        })
        .collect();

    SqlitePortBriefManifest {
        contract_name: doc.name.clone(),
        contract_version: doc.version.clone(),
        fingerprint_version: fp.version,
        fingerprint_sha256: sha,
        tables: briefs,
        ledger: doc.ledger.clone(),
        pragmas: doc.pragmas.clone(),
    }
}

/// Render a deterministic Markdown brief for a single SQLite table.
#[must_use]
pub fn render_sqlite_table_markdown(table: &SqliteTableDoc) -> String {
    let mut out = format!("# Table `{}`\n\n", table.name);
    let mut opts = Vec::new();
    if table.strict {
        opts.push("STRICT");
    }
    if table.without_rowid {
        opts.push("WITHOUT ROWID");
    }
    if !opts.is_empty() {
        out.push_str(&format!("- Options: `{}`\n\n", opts.join(", ")));
    }

    let mut cols = table.columns.clone();
    cols.sort_by(|a, b| a.name.cmp(&b.name));
    out.push_str("## Columns\n\n");
    out.push_str("| Column | Affinity | Declared | Null | PK | Unique | Default |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- | --- |\n");
    for col in &cols {
        out.push_str(&format!(
            "| `{}` | `{}` | {} | {} | {} | {} | {} |\n",
            col.name,
            col.type_affinity.as_str(),
            col.declared_type.as_deref().unwrap_or("-"),
            if col.nullable { "NULL" } else { "NOT NULL" },
            if col.primary_key { "yes" } else { "no" },
            if col.unique { "yes" } else { "no" },
            col.default_expr.as_deref().unwrap_or("-"),
        ));
    }

    if !table.foreign_keys.is_empty() {
        let mut fks = table.foreign_keys.clone();
        fks.sort_by(|a, b| (&a.ref_table, &a.from_cols).cmp(&(&b.ref_table, &b.from_cols)));
        out.push_str("\n## Foreign Keys\n\n");
        for fk in &fks {
            out.push_str(&format!(
                "- `({})` -> `{}({})` (ON DELETE `{}`, ON UPDATE `{}`)\n",
                fk.from_cols.join(", "),
                fk.ref_table,
                fk.ref_cols.join(", "),
                fk.on_delete.as_str(),
                fk.on_update.as_str(),
            ));
        }
    }

    if !table.indexes.is_empty() {
        let mut idxs = table.indexes.clone();
        idxs.sort_by(|a, b| a.name.cmp(&b.name));
        out.push_str("\n## Indexes\n\n");
        for idx in &idxs {
            let unique = if idx.is_unique { "UNIQUE " } else { "" };
            let partial = match (&idx.is_partial, &idx.where_clause) {
                (true, Some(w)) => format!(" WHERE {w}"),
                (true, None) => " (partial)".to_owned(),
                (false, _) => String::new(),
            };
            out.push_str(&format!(
                "- `{}`: {unique}`({})`{partial}\n",
                idx.name,
                idx.cols.join(", ")
            ));
        }
    }

    if !table.citations.is_empty() {
        out.push_str("\n## Citations\n\n");
        for c in &table.citations {
            out.push_str(&format!("- `{}:{}-{}`\n", c.file, c.start_line, c.end_line));
        }
    }
    out
}

/// Render a deterministic top-level store brief Markdown document.
#[must_use]
pub fn render_sqlite_store_markdown(manifest: &SqlitePortBriefManifest) -> String {
    let mut out = format!(
        "# SQLite Store Brief: `{}`\n\n\
         - Contract version: `{}`\n\
         - Fingerprint: `v{}` (`sha256:{}`)\n\
         - Tables: {}\n",
        manifest.contract_name,
        manifest.contract_version,
        manifest.fingerprint_version,
        manifest.fingerprint_sha256,
        manifest.tables.len(),
    );
    if let Some(ledger) = &manifest.ledger {
        out.push_str(&format!(
            "\n## Migration Ledger\n\n- Table: `{}`\n- Version column: `{}`\n- Applied versions: {}\n",
            ledger.table_name,
            ledger.version_col,
            if ledger.versions.is_empty() {
                "(none)".to_owned()
            } else {
                ledger.versions.join(", ")
            }
        ));
    }
    if let Some(pragmas) = &manifest.pragmas {
        out.push_str(&format!(
            "\n## Required PRAGMAs\n\n\
             - `journal_mode = {}`\n\
             - `synchronous >= {}`\n\
             - `foreign_keys = {}`\n\
             - `busy_timeout >= {}ms`\n",
            pragmas.journal_mode.as_str(),
            pragmas.synchronous.as_str(),
            if pragmas.foreign_keys_on { "ON" } else { "OFF" },
            pragmas.busy_timeout_min_ms,
        ));
    }
    out.push_str("\n## Tables\n\n");
    for t in &manifest.tables {
        out.push_str(&format!(
            "- `{}` ({} cols, {} FKs, {} indexes{}{})\n",
            t.name,
            t.column_count,
            t.foreign_key_count,
            t.index_count,
            if t.strict { ", STRICT" } else { "" },
            if t.without_rowid {
                ", WITHOUT ROWID"
            } else {
                ""
            },
        ));
    }
    out
}

fn slugify(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}
