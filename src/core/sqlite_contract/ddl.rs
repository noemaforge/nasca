//! Pure SQLite DDL & migration parser (issue #221).
//!
//! Handles UTF-8 safely without panicking, skips `--` line comments and
//! `/* ... */` block comments, supports `"..."` / `[...]` / `` `...` `` quoted
//! identifiers and `'...'` string literals with `''` escaping, and extracts:
//! - `CREATE [TEMP|TEMPORARY] TABLE [IF NOT EXISTS] [schema.]name (...) [WITHOUT ROWID] [STRICT]`
//! - Column definitions with SQLite type affinity, `NOT NULL`/`NULL`, `PRIMARY KEY`,
//!   `UNIQUE`, `DEFAULT <expr>`, and inline `REFERENCES`
//! - Table-level `PRIMARY KEY`, `UNIQUE`, and `FOREIGN KEY ... REFERENCES ...`
//! - `CREATE [UNIQUE] INDEX [IF NOT EXISTS] [schema.]name ON [schema.]table (...) [WHERE ...]`
//! - `ALTER TABLE [schema.]table ADD [COLUMN] <col_def>`
//! - `PRAGMA journal_mode`, `synchronous`, `foreign_keys`, and `busy_timeout`

use std::collections::BTreeMap;

use crate::core::fragment::Citation;

use super::schema::{
    SqliteColumnDoc, SqliteFkAction, SqliteForeignKeyDoc, SqliteIndexDoc, SqliteJournalMode,
    SqlitePragmaDoc, SqliteSynchronousMode, SqliteTableDoc, SqliteTypeAffinity,
};

/// Result of parsing one or more SQLite migration / DDL files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SqliteDdlExtraction {
    /// Parsed tables (in first-seen order, with indexes and `ALTER TABLE` columns attached).
    pub tables: Vec<SqliteTableDoc>,
    /// Merged `PRAGMA` settings observed across statements, if any.
    pub pragmas: Option<SqlitePragmaDoc>,
    /// Non-fatal warnings for statements that could not be fully parsed.
    pub warnings: Vec<String>,
}

/// A top-level SQL statement sliced out with its 1-based line span.
#[derive(Debug, Clone)]
struct SqlStatement {
    file: String,
    start_line: u32,
    end_line: u32,
    raw: String,
    /// Raw verbatim lines of the source file sliced for `[start_line..=end_line]`.
    snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokKind {
    Word(String),
    QuotedIdent(String),
    StrLit(String),
    LParen,
    RParen,
    Comma,
    Dot,
    Eq,
    Other(char),
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokKind,
    start: usize,
    end: usize,
}

impl Token {
    fn is_kw(&self, kw: &str) -> bool {
        matches!(&self.kind, TokKind::Word(w) if w.eq_ignore_ascii_case(kw))
    }

    fn as_ident(&self) -> Option<&str> {
        match &self.kind {
            TokKind::Word(w) | TokKind::QuotedIdent(w) => Some(w.as_str()),
            _ => None,
        }
    }

    fn as_value_str(&self) -> Option<&str> {
        match &self.kind {
            TokKind::Word(w) | TokKind::QuotedIdent(w) | TokKind::StrLit(w) => Some(w.as_str()),
            _ => None,
        }
    }
}

/// Extract SQLite tables, indexes, foreign keys, `ALTER TABLE ADD COLUMN`
/// additions, and `PRAGMA` settings from a slice of `(repo_relative_path, sql)` files.
#[must_use]
pub fn extract_ddl_from_files(files: &[(String, String)]) -> SqliteDdlExtraction {
    let mut table_order: Vec<String> = Vec::new();
    let mut tables_by_key: BTreeMap<String, SqliteTableDoc> = BTreeMap::new();
    let mut pending_indexes: Vec<SqliteIndexDoc> = Vec::new();
    let mut journal_mode: Option<SqliteJournalMode> = None;
    let mut synchronous: Option<SqliteSynchronousMode> = None;
    let mut foreign_keys_on: Option<bool> = None;
    let mut busy_timeout_min_ms: Option<u64> = None;
    let mut pragma_citations: Vec<Citation> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    for (path, sql) in files {
        for stmt in split_statements(path, sql) {
            let tokens = tokenize(&stmt.raw);
            if tokens.is_empty() {
                continue;
            }
            let citation = make_citation(&stmt);
            if tokens[0].is_kw("PRAGMA") {
                if let Some((key, val)) = parse_pragma_stmt(&tokens) {
                    let mut matched = false;
                    match key.to_ascii_lowercase().as_str() {
                        "journal_mode" => {
                            if let Some(mode) = SqliteJournalMode::parse(&val) {
                                journal_mode = Some(mode);
                                matched = true;
                            }
                        }
                        "synchronous" => {
                            if let Some(mode) = SqliteSynchronousMode::parse(&val) {
                                synchronous = Some(mode);
                                matched = true;
                            }
                        }
                        "foreign_keys" => {
                            if let Some(on) = parse_pragma_bool(&val) {
                                foreign_keys_on = Some(on);
                                matched = true;
                            }
                        }
                        "busy_timeout" => {
                            if let Ok(ms) = val.trim().parse::<u64>() {
                                busy_timeout_min_ms = Some(ms);
                                matched = true;
                            }
                        }
                        _ => {}
                    }
                    if matched && let Some(c) = citation {
                        pragma_citations.push(c);
                    }
                }
                continue;
            }
            if tokens[0].is_kw("CREATE") {
                if let Some(table) = parse_create_table(&stmt.raw, &tokens, citation.clone()) {
                    let key = table.name.to_ascii_lowercase();
                    if !tables_by_key.contains_key(&key) {
                        table_order.push(key.clone());
                    }
                    tables_by_key.insert(key, table);
                    continue;
                }
                if let Some(index) = parse_create_index(&stmt.raw, &tokens, citation) {
                    pending_indexes.push(index);
                    continue;
                }
                continue;
            }
            if tokens[0].is_kw("ALTER") {
                match parse_alter_add_column(&stmt.raw, &tokens, citation) {
                    Ok(Some((table_name, col, fk))) => {
                        let key = table_name.to_ascii_lowercase();
                        if let Some(table) = tables_by_key.get_mut(&key) {
                            let col_key = col.name.to_ascii_lowercase();
                            if !table
                                .columns
                                .iter()
                                .any(|c| c.name.eq_ignore_ascii_case(&col_key))
                            {
                                table.columns.push(col);
                            }
                            if let Some(fk_doc) = fk {
                                table.foreign_keys.push(fk_doc);
                            }
                        } else {
                            warnings.push(format!(
                                "{}:{}: ALTER TABLE references unknown table {:?}",
                                stmt.file, stmt.start_line, table_name
                            ));
                        }
                    }
                    Ok(None) => {}
                    Err(msg) => warnings.push(format!("{}:{}: {msg}", stmt.file, stmt.start_line)),
                }
            }
        }
    }

    for index in pending_indexes {
        let key = index.table.to_ascii_lowercase();
        if let Some(table) = tables_by_key.get_mut(&key) {
            if let Some(existing) = table
                .indexes
                .iter_mut()
                .find(|i| i.name.eq_ignore_ascii_case(&index.name))
            {
                *existing = index;
            } else {
                table.indexes.push(index);
            }
        } else {
            warnings.push(format!(
                "CREATE INDEX {:?} references unknown table {:?}",
                index.name, index.table
            ));
        }
    }

    let tables = table_order
        .into_iter()
        .filter_map(|key| tables_by_key.remove(&key))
        .collect();

    let pragmas = if journal_mode.is_some()
        || synchronous.is_some()
        || foreign_keys_on.is_some()
        || busy_timeout_min_ms.is_some()
    {
        Some(SqlitePragmaDoc {
            journal_mode: journal_mode.unwrap_or(SqliteJournalMode::Delete),
            synchronous: synchronous.unwrap_or(SqliteSynchronousMode::Full),
            foreign_keys_on: foreign_keys_on.unwrap_or(false),
            busy_timeout_min_ms: busy_timeout_min_ms.unwrap_or(0),
            citations: pragma_citations,
        })
    } else {
        None
    };

    SqliteDdlExtraction {
        tables,
        pragmas,
        warnings,
    }
}

/// Extract `(without_rowid, strict)` table options from a `CREATE TABLE` SQL string.
#[must_use]
pub fn parse_table_options_from_create_sql(sql: &str) -> (bool, bool) {
    let tokens = tokenize(sql);
    let Some(open_idx) = tokens.iter().position(|t| t.kind == TokKind::LParen) else {
        return (false, false);
    };
    let Some(close_idx) = matching_rparen(&tokens, open_idx) else {
        return (false, false);
    };
    parse_table_options(&tokens[close_idx + 1..])
}

/// Extract `(is_partial, where_clause)` from a `CREATE INDEX` SQL string.
#[must_use]
pub fn parse_index_partial_from_create_sql(sql: &str) -> (bool, Option<String>) {
    let tokens = tokenize(sql);
    let Some(open_idx) = tokens.iter().position(|t| t.kind == TokKind::LParen) else {
        return (false, None);
    };
    let Some(close_idx) = matching_rparen(&tokens, open_idx) else {
        return (false, None);
    };
    if let Some(where_tok) = tokens.get(close_idx + 1)
        && where_tok.is_kw("WHERE")
        && let Some(first_pred) = tokens.get(close_idx + 2)
    {
        let clause = normalize_ws(&sql[first_pred.start..]);
        let clause = clause.trim_end_matches(';').trim().to_owned();
        if !clause.is_empty() {
            return (true, Some(clause));
        }
    }
    (false, None)
}

/// Split SQL source into top-level statements separated by `;` outside
/// comments, string literals, and quoted identifiers.
fn split_statements(file: &str, sql: &str) -> Vec<SqlStatement> {
    let lines: Vec<&str> = sql.split('\n').collect();
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut stmt_start = 0usize;
    let mut line = 1u32;
    let mut stmt_has_code = false;
    let mut stmt_first_code_line = 1u32;
    let mut stmt_last_code_line = 1u32;

    while i < bytes.len() {
        let b = bytes[i];
        // Line comment `--`
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment `/* ... */`
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            if i == bytes.len() - 1 {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                i += 1;
            }
            continue;
        }
        // Quoted literals / identifiers
        if b == b'\'' || b == b'"' || b == b'`' {
            if !stmt_has_code {
                stmt_has_code = true;
                stmt_first_code_line = line;
            }
            let quote = b;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                if bytes[i] == quote {
                    if i + 1 < bytes.len() && bytes[i + 1] == quote {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            stmt_last_code_line = line;
            continue;
        }
        if b == b'[' {
            if !stmt_has_code {
                stmt_has_code = true;
                stmt_first_code_line = line;
            }
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                if bytes[i] == b']' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            stmt_last_code_line = line;
            continue;
        }
        if b == b';' {
            if stmt_has_code {
                let raw = sql[stmt_start..i].to_owned();
                let (s_line, e_line) = (
                    stmt_first_code_line,
                    stmt_last_code_line.max(stmt_first_code_line),
                );
                let snippet = slice_lines(&lines, s_line, e_line);
                out.push(SqlStatement {
                    file: file.to_owned(),
                    start_line: s_line,
                    end_line: e_line,
                    raw,
                    snippet,
                });
            }
            i += 1;
            stmt_start = i;
            stmt_has_code = false;
            continue;
        }
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if !b.is_ascii_whitespace() {
            if !stmt_has_code {
                stmt_has_code = true;
                stmt_first_code_line = line;
            }
            stmt_last_code_line = line;
        }
        i += 1;
    }

    if stmt_has_code && stmt_start < sql.len() {
        let raw = sql[stmt_start..].to_owned();
        let (s_line, e_line) = (
            stmt_first_code_line,
            stmt_last_code_line.max(stmt_first_code_line),
        );
        let snippet = slice_lines(&lines, s_line, e_line);
        out.push(SqlStatement {
            file: file.to_owned(),
            start_line: s_line,
            end_line: e_line,
            raw,
            snippet,
        });
    }
    out
}

fn slice_lines(lines: &[&str], start_line: u32, end_line: u32) -> String {
    let s = start_line.saturating_sub(1) as usize;
    let e = (end_line as usize).min(lines.len());
    if s >= e {
        return String::new();
    }
    lines[s..e]
        .iter()
        .map(|l| l.trim_end_matches('\r'))
        .collect::<Vec<_>>()
        .join("\n")
}

fn make_citation(stmt: &SqlStatement) -> Option<Citation> {
    if stmt.snippet.is_empty() || stmt.end_line < stmt.start_line {
        return None;
    }
    // Respect the 16-line citation span cap if a CREATE TABLE is large:
    // truncate the citation to the statement's header lines so it always verifies
    // cleanly against CitationReader while still containing the table/index/pragma anchor.
    let capped_end = stmt.end_line.min(stmt.start_line.saturating_add(15));
    let snippet = if capped_end < stmt.end_line {
        stmt.snippet
            .split('\n')
            .take((capped_end - stmt.start_line + 1) as usize)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        stmt.snippet.clone()
    };
    Some(Citation {
        file: stmt.file.clone(),
        start_line: stmt.start_line,
        end_line: capped_end,
        snippet,
    })
}

/// Tokenize SQL text while stripping comments and preserving UTF-8 byte offsets.
fn tokenize(sql: &str) -> Vec<Token> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            if i == bytes.len() - 1 {
                i += 1;
            }
            continue;
        }
        if b == b'"' || b == b'`' {
            let start = i;
            let quote = b;
            i += 1;
            let mut val = String::new();
            while i < bytes.len() {
                if bytes[i] == quote {
                    if i + 1 < bytes.len() && bytes[i + 1] == quote {
                        val.push(quote as char);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                let ch = sql[i..].chars().next().unwrap_or(' ');
                val.push(ch);
                i += ch.len_utf8();
            }
            tokens.push(Token {
                kind: TokKind::QuotedIdent(val),
                start,
                end: i,
            });
            continue;
        }
        if b == b'\'' {
            let start = i;
            i += 1;
            let mut val = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                        val.push('\'');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                let ch = sql[i..].chars().next().unwrap_or(' ');
                val.push(ch);
                i += ch.len_utf8();
            }
            tokens.push(Token {
                kind: TokKind::StrLit(val),
                start,
                end: i,
            });
            continue;
        }
        if b == b'[' {
            let start = i;
            i += 1;
            let inner_start = i;
            while i < bytes.len() && bytes[i] != b']' {
                i += 1;
            }
            let val = sql[inner_start..i].to_owned();
            if i < bytes.len() {
                i += 1;
            }
            tokens.push(Token {
                kind: TokKind::QuotedIdent(val),
                start,
                end: i,
            });
            continue;
        }
        let kind = match b {
            b'(' => {
                i += 1;
                TokKind::LParen
            }
            b')' => {
                i += 1;
                TokKind::RParen
            }
            b',' => {
                i += 1;
                TokKind::Comma
            }
            b'.' => {
                i += 1;
                TokKind::Dot
            }
            b'=' => {
                i += 1;
                TokKind::Eq
            }
            _ => {
                let start = i;
                let ch = sql[i..].chars().next().unwrap_or(' ');
                if ch.is_alphanumeric() || ch == '_' || ch == '$' {
                    i += ch.len_utf8();
                    while i < bytes.len() {
                        let next = sql[i..].chars().next().unwrap_or(' ');
                        if next.is_alphanumeric() || next == '_' || next == '$' {
                            i += next.len_utf8();
                        } else {
                            break;
                        }
                    }
                    tokens.push(Token {
                        kind: TokKind::Word(sql[start..i].to_owned()),
                        start,
                        end: i,
                    });
                    continue;
                }
                i += ch.len_utf8();
                tokens.push(Token {
                    kind: TokKind::Other(ch),
                    start,
                    end: i,
                });
                continue;
            }
        };
        tokens.push(Token {
            kind,
            start: i - 1,
            end: i,
        });
    }
    tokens
}

fn matching_rparen(tokens: &[Token], open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate().skip(open_idx) {
        match tok.kind {
            TokKind::LParen => depth += 1,
            TokKind::RParen => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_commas(tokens: &[Token]) -> Vec<&[Token]> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, tok) in tokens.iter().enumerate() {
        match tok.kind {
            TokKind::LParen => depth += 1,
            TokKind::RParen => depth = depth.saturating_sub(1),
            TokKind::Comma if depth == 0 => {
                if start < idx {
                    parts.push(&tokens[start..idx]);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        parts.push(&tokens[start..]);
    }
    parts
}

/// Parse `[schema.]name` starting at `idx`, returning `(unqualified_name, next_idx)`.
fn parse_object_name(tokens: &[Token], idx: usize) -> Option<(String, usize)> {
    let first = tokens.get(idx)?.as_ident()?;
    if tokens.get(idx + 1).is_some_and(|t| t.kind == TokKind::Dot)
        && let Some(second) = tokens.get(idx + 2).and_then(Token::as_ident)
    {
        return Some((second.to_owned(), idx + 3));
    }
    Some((first.to_owned(), idx + 1))
}

fn parse_table_options(tokens: &[Token]) -> (bool, bool) {
    let mut without_rowid = false;
    let mut strict = false;
    let mut i = 0usize;
    while i < tokens.len() {
        if tokens[i].is_kw("WITHOUT") && tokens.get(i + 1).is_some_and(|t| t.is_kw("ROWID")) {
            without_rowid = true;
            i += 2;
            continue;
        }
        if tokens[i].is_kw("STRICT") {
            strict = true;
        }
        i += 1;
    }
    (without_rowid, strict)
}

fn parse_pragma_stmt(tokens: &[Token]) -> Option<(String, String)> {
    let (name, idx) = parse_object_name(tokens, 1)?;
    let next = tokens.get(idx)?;
    if next.kind == TokKind::Eq {
        let val_tokens = &tokens[idx + 1..];
        if val_tokens.is_empty() {
            return None;
        }
        let val = val_tokens
            .iter()
            .filter_map(Token::as_value_str)
            .collect::<Vec<_>>()
            .join(" ");
        return Some((name, val));
    }
    if next.kind == TokKind::LParen {
        let close = matching_rparen(tokens, idx)?;
        let val_tokens = &tokens[idx + 1..close];
        let val = val_tokens
            .iter()
            .filter_map(Token::as_value_str)
            .collect::<Vec<_>>()
            .join(" ");
        return Some((name, val));
    }
    None
}

fn parse_pragma_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "1" | "ON" | "TRUE" | "YES" => Some(true),
        "0" | "OFF" | "FALSE" | "NO" => Some(false),
        _ => None,
    }
}

fn parse_create_table(
    raw_sql: &str,
    tokens: &[Token],
    citation: Option<Citation>,
) -> Option<SqliteTableDoc> {
    let mut i = 1usize;
    if tokens
        .get(i)
        .is_some_and(|t| t.is_kw("TEMP") || t.is_kw("TEMPORARY"))
    {
        i += 1;
    }
    if !tokens.get(i).is_some_and(|t| t.is_kw("TABLE")) {
        return None;
    }
    i += 1;
    if tokens.get(i).is_some_and(|t| t.is_kw("IF"))
        && tokens.get(i + 1).is_some_and(|t| t.is_kw("NOT"))
        && tokens.get(i + 2).is_some_and(|t| t.is_kw("EXISTS"))
    {
        i += 3;
    }
    let (name, after_name) = parse_object_name(tokens, i)?;
    let open_tok = tokens.get(after_name)?;
    if open_tok.kind != TokKind::LParen {
        // `CREATE TABLE ... AS SELECT ...` is skipped.
        return None;
    }
    let close_idx = matching_rparen(tokens, after_name)?;
    let (without_rowid, strict) = parse_table_options(&tokens[close_idx + 1..]);

    let body = &tokens[after_name + 1..close_idx];
    let mut columns: Vec<SqliteColumnDoc> = Vec::new();
    let mut foreign_keys: Vec<SqliteForeignKeyDoc> = Vec::new();
    let mut table_pk_cols: Vec<String> = Vec::new();
    let mut table_unique_single_cols: Vec<String> = Vec::new();

    for part in split_top_level_commas(body) {
        if part.is_empty() {
            continue;
        }
        let mut start = 0usize;
        if part[0].is_kw("CONSTRAINT") {
            start = 2;
        }
        let Some(head) = part.get(start) else {
            continue;
        };
        if head.is_kw("PRIMARY") && part.get(start + 1).is_some_and(|t| t.is_kw("KEY")) {
            if let Some(cols) = extract_paren_col_list(part, start + 2) {
                table_pk_cols.extend(cols);
            }
            continue;
        }
        if head.is_kw("UNIQUE") {
            if let Some(cols) = extract_paren_col_list(part, start + 1)
                && cols.len() == 1
            {
                table_unique_single_cols.push(cols[0].clone());
            }
            continue;
        }
        if head.is_kw("CHECK") {
            continue;
        }
        if head.is_kw("FOREIGN") && part.get(start + 1).is_some_and(|t| t.is_kw("KEY")) {
            if let Some(fk) = parse_table_foreign_key(part, start + 2, citation.clone()) {
                foreign_keys.push(fk);
            }
            continue;
        }
        if let Some((col, inline_fk)) = parse_column_def(raw_sql, part, citation.clone()) {
            if let Some(fk) = inline_fk {
                foreign_keys.push(fk);
            }
            columns.push(col);
        }
    }

    for pk_col in table_pk_cols {
        if let Some(col) = columns
            .iter_mut()
            .find(|c| c.name.eq_ignore_ascii_case(&pk_col))
        {
            col.primary_key = true;
            // In SQLite STRICT tables or explicit PKs, keep explicit NOT NULL status unchanged
            // unless declared, matching PRAGMA table_info semantics.
        }
    }
    for uq_col in table_unique_single_cols {
        if let Some(col) = columns
            .iter_mut()
            .find(|c| c.name.eq_ignore_ascii_case(&uq_col))
        {
            col.unique = true;
        }
    }

    Some(SqliteTableDoc {
        name,
        columns,
        foreign_keys,
        indexes: Vec::new(),
        without_rowid,
        strict,
        citations: citation.into_iter().collect(),
    })
}

fn parse_column_def(
    raw_sql: &str,
    tokens: &[Token],
    citation: Option<Citation>,
) -> Option<(SqliteColumnDoc, Option<SqliteForeignKeyDoc>)> {
    let col_name = tokens.first()?.as_ident()?.to_owned();
    let mut i = 1usize;

    // Collect declared type tokens until a column constraint keyword.
    let mut type_parts: Vec<&str> = Vec::new();
    while i < tokens.len() {
        let tok = &tokens[i];
        if is_column_constraint_start(tok) {
            break;
        }
        if tok.kind == TokKind::LParen {
            if let Some(close) = matching_rparen(tokens, i) {
                let slice = raw_sql[tok.start..tokens[close].end].trim();
                type_parts.push(slice);
                i = close + 1;
                continue;
            }
            break;
        }
        if let Some(s) = tok.as_ident() {
            type_parts.push(s);
        }
        i += 1;
    }

    let declared_type = if type_parts.is_empty() {
        None
    } else {
        Some(normalize_ws(&type_parts.join(" ")))
    };
    let type_affinity = declared_type.as_deref().map_or(
        SqliteTypeAffinity::Blob,
        SqliteTypeAffinity::from_declared_type,
    );

    let mut nullable = true;
    let mut primary_key = false;
    let mut unique = false;
    let mut default_expr: Option<String> = None;
    let mut inline_fk: Option<SqliteForeignKeyDoc> = None;

    while i < tokens.len() {
        let tok = &tokens[i];
        if tok.is_kw("CONSTRAINT") {
            i += 2;
            continue;
        }
        if tok.is_kw("NOT") && tokens.get(i + 1).is_some_and(|t| t.is_kw("NULL")) {
            nullable = false;
            i += 2;
            continue;
        }
        if tok.is_kw("NULL") {
            nullable = true;
            i += 1;
            continue;
        }
        if tok.is_kw("PRIMARY") && tokens.get(i + 1).is_some_and(|t| t.is_kw("KEY")) {
            primary_key = true;
            i += 2;
            if tokens
                .get(i)
                .is_some_and(|t| t.is_kw("ASC") || t.is_kw("DESC"))
            {
                i += 1;
            }
            i = skip_on_conflict(tokens, i);
            if tokens.get(i).is_some_and(|t| t.is_kw("AUTOINCREMENT")) {
                i += 1;
            }
            continue;
        }
        if tok.is_kw("UNIQUE") {
            unique = true;
            i = skip_on_conflict(tokens, i + 1);
            continue;
        }
        if tok.is_kw("DEFAULT") {
            i += 1;
            if let Some(next) = tokens.get(i) {
                if next.kind == TokKind::LParen
                    && let Some(close) = matching_rparen(tokens, i)
                {
                    default_expr = Some(normalize_ws(&raw_sql[next.start..tokens[close].end]));
                    i = close + 1;
                    continue;
                }
                let start_off = next.start;
                let mut end_off = next.end;
                i += 1;
                // Handle signed numeric literals like `DEFAULT -1` or `DEFAULT +0`.
                if matches!(next.kind, TokKind::Other('-') | TokKind::Other('+'))
                    && let Some(num) = tokens.get(i)
                {
                    end_off = num.end;
                    i += 1;
                }
                default_expr = Some(normalize_ws(&raw_sql[start_off..end_off]));
            }
            continue;
        }
        if tok.is_kw("CHECK") {
            if tokens.get(i + 1).is_some_and(|t| t.kind == TokKind::LParen)
                && let Some(close) = matching_rparen(tokens, i + 1)
            {
                i = close + 1;
                continue;
            }
            i += 1;
            continue;
        }
        if tok.is_kw("GENERATED") || tok.is_kw("AS") {
            if tok.is_kw("GENERATED") && tokens.get(i + 1).is_some_and(|t| t.is_kw("ALWAYS")) {
                i += 2;
            }
            if tokens.get(i).is_some_and(|t| t.is_kw("AS")) {
                i += 1;
            }
            if tokens.get(i).is_some_and(|t| t.kind == TokKind::LParen)
                && let Some(close) = matching_rparen(tokens, i)
            {
                i = close + 1;
            }
            if tokens
                .get(i)
                .is_some_and(|t| t.is_kw("STORED") || t.is_kw("VIRTUAL"))
            {
                i += 1;
            }
            continue;
        }
        if tok.is_kw("COLLATE") {
            i += 2;
            continue;
        }
        if tok.is_kw("REFERENCES") {
            if let Some((fk, next_i)) =
                parse_references_clause(tokens, i, vec![col_name.clone()], citation.clone())
            {
                inline_fk = Some(fk);
                i = next_i;
                continue;
            }
            i += 1;
            continue;
        }
        i += 1;
    }

    let col = SqliteColumnDoc {
        name: col_name,
        declared_type,
        type_affinity,
        nullable,
        primary_key,
        unique,
        default_expr,
        citations: Vec::new(),
    };
    Some((col, inline_fk))
}

fn is_column_constraint_start(tok: &Token) -> bool {
    matches!(
        &tok.kind,
        TokKind::Word(w) if matches!(
            w.to_ascii_uppercase().as_str(),
            "CONSTRAINT"
                | "PRIMARY"
                | "NOT"
                | "NULL"
                | "UNIQUE"
                | "CHECK"
                | "DEFAULT"
                | "COLLATE"
                | "REFERENCES"
                | "GENERATED"
                | "AS"
        )
    )
}

fn skip_on_conflict(tokens: &[Token], i: usize) -> usize {
    if tokens.get(i).is_some_and(|t| t.is_kw("ON"))
        && tokens.get(i + 1).is_some_and(|t| t.is_kw("CONFLICT"))
    {
        return i + 3;
    }
    i
}

fn parse_table_foreign_key(
    tokens: &[Token],
    start: usize,
    citation: Option<Citation>,
) -> Option<SqliteForeignKeyDoc> {
    let from_cols = extract_paren_col_list(tokens, start)?;
    let close = matching_rparen(tokens, start)?;
    let ref_idx = close + 1;
    if !tokens.get(ref_idx).is_some_and(|t| t.is_kw("REFERENCES")) {
        return None;
    }
    parse_references_clause(tokens, ref_idx, from_cols, citation).map(|(fk, _)| fk)
}

fn parse_references_clause(
    tokens: &[Token],
    ref_kw_idx: usize,
    from_cols: Vec<String>,
    citation: Option<Citation>,
) -> Option<(SqliteForeignKeyDoc, usize)> {
    let (ref_table, mut i) = parse_object_name(tokens, ref_kw_idx + 1)?;
    let mut ref_cols = Vec::new();
    if tokens.get(i).is_some_and(|t| t.kind == TokKind::LParen)
        && let Some(close) = matching_rparen(tokens, i)
    {
        for part in split_top_level_commas(&tokens[i + 1..close]) {
            if let Some(name) = part.first().and_then(Token::as_ident) {
                ref_cols.push(name.to_owned());
            }
        }
        i = close + 1;
    }

    let mut on_delete = SqliteFkAction::NoAction;
    let mut on_update = SqliteFkAction::NoAction;
    while i < tokens.len() {
        if tokens[i].is_kw("ON")
            && let Some(ev) = tokens.get(i + 1)
            && (ev.is_kw("DELETE") || ev.is_kw("UPDATE"))
        {
            let is_delete = ev.is_kw("DELETE");
            let (action, next_i) = parse_fk_action(tokens, i + 2);
            if is_delete {
                on_delete = action;
            } else {
                on_update = action;
            }
            i = next_i;
            continue;
        }
        if tokens[i].is_kw("MATCH") {
            i += 2;
            continue;
        }
        if tokens[i].is_kw("NOT") && tokens.get(i + 1).is_some_and(|t| t.is_kw("DEFERRABLE")) {
            i += 2;
            if tokens.get(i).is_some_and(|t| t.is_kw("INITIALLY")) {
                i += 2;
            }
            continue;
        }
        if tokens[i].is_kw("DEFERRABLE") {
            i += 1;
            if tokens.get(i).is_some_and(|t| t.is_kw("INITIALLY")) {
                i += 2;
            }
            continue;
        }
        break;
    }

    Some((
        SqliteForeignKeyDoc {
            from_cols,
            ref_table,
            ref_cols,
            on_delete,
            on_update,
            citations: citation.into_iter().collect(),
        },
        i,
    ))
}

fn parse_fk_action(tokens: &[Token], idx: usize) -> (SqliteFkAction, usize) {
    let Some(first) = tokens.get(idx) else {
        return (SqliteFkAction::NoAction, idx);
    };
    if first.is_kw("CASCADE") {
        return (SqliteFkAction::Cascade, idx + 1);
    }
    if first.is_kw("RESTRICT") {
        return (SqliteFkAction::Restrict, idx + 1);
    }
    if first.is_kw("SET") {
        if tokens.get(idx + 1).is_some_and(|t| t.is_kw("NULL")) {
            return (SqliteFkAction::SetNull, idx + 2);
        }
        if tokens.get(idx + 1).is_some_and(|t| t.is_kw("DEFAULT")) {
            return (SqliteFkAction::SetDefault, idx + 2);
        }
    }
    if first.is_kw("NO") && tokens.get(idx + 1).is_some_and(|t| t.is_kw("ACTION")) {
        return (SqliteFkAction::NoAction, idx + 2);
    }
    (SqliteFkAction::NoAction, idx)
}

fn extract_paren_col_list(tokens: &[Token], open_idx: usize) -> Option<Vec<String>> {
    if tokens.get(open_idx)?.kind != TokKind::LParen {
        return None;
    }
    let close = matching_rparen(tokens, open_idx)?;
    let mut cols = Vec::new();
    for part in split_top_level_commas(&tokens[open_idx + 1..close]) {
        if let Some(name) = part.first().and_then(Token::as_ident) {
            cols.push(name.to_owned());
        }
    }
    Some(cols)
}

fn parse_create_index(
    raw_sql: &str,
    tokens: &[Token],
    citation: Option<Citation>,
) -> Option<SqliteIndexDoc> {
    let mut i = 1usize;
    let is_unique = if tokens.get(i).is_some_and(|t| t.is_kw("UNIQUE")) {
        i += 1;
        true
    } else {
        false
    };
    if !tokens.get(i).is_some_and(|t| t.is_kw("INDEX")) {
        return None;
    }
    i += 1;
    if tokens.get(i).is_some_and(|t| t.is_kw("IF"))
        && tokens.get(i + 1).is_some_and(|t| t.is_kw("NOT"))
        && tokens.get(i + 2).is_some_and(|t| t.is_kw("EXISTS"))
    {
        i += 3;
    }
    let (name, after_name) = parse_object_name(tokens, i)?;
    if !tokens.get(after_name).is_some_and(|t| t.is_kw("ON")) {
        return None;
    }
    let (table, after_table) = parse_object_name(tokens, after_name + 1)?;
    if tokens.get(after_table)?.kind != TokKind::LParen {
        return None;
    }
    let close = matching_rparen(tokens, after_table)?;
    let mut cols = Vec::new();
    for part in split_top_level_commas(&tokens[after_table + 1..close]) {
        if part.is_empty() {
            continue;
        }
        // Strip trailing ASC/DESC and COLLATE <name> from indexed column expressions.
        let mut end = part.len();
        if end > 1 && part[end - 1].is_kw("ASC") || end > 1 && part[end - 1].is_kw("DESC") {
            end -= 1;
        }
        if end > 2 && part[end - 2].is_kw("COLLATE") {
            end -= 2;
        }
        let trimmed = &part[..end];
        if trimmed.len() == 1
            && let Some(ident) = trimmed[0].as_ident()
        {
            cols.push(ident.to_owned());
        } else if !trimmed.is_empty() {
            let expr = normalize_ws(&raw_sql[trimmed[0].start..trimmed[trimmed.len() - 1].end]);
            cols.push(expr);
        }
    }
    if cols.is_empty() {
        return None;
    }
    let (is_partial, where_clause) = if let Some(where_tok) = tokens.get(close + 1)
        && where_tok.is_kw("WHERE")
        && let Some(first_pred) = tokens.get(close + 2)
    {
        let clause = normalize_ws(&raw_sql[first_pred.start..]);
        if clause.is_empty() {
            (false, None)
        } else {
            (true, Some(clause))
        }
    } else {
        (false, None)
    };

    Some(SqliteIndexDoc {
        name,
        table,
        cols,
        is_unique,
        is_partial,
        where_clause,
        citations: citation.into_iter().collect(),
    })
}

fn parse_alter_add_column(
    raw_sql: &str,
    tokens: &[Token],
    citation: Option<Citation>,
) -> Result<Option<(String, SqliteColumnDoc, Option<SqliteForeignKeyDoc>)>, String> {
    if !tokens.get(1).is_some_and(|t| t.is_kw("TABLE")) {
        return Ok(None);
    }
    let Some((table_name, after_table)) = parse_object_name(tokens, 2) else {
        return Ok(None);
    };
    if !tokens.get(after_table).is_some_and(|t| t.is_kw("ADD")) {
        return Ok(None);
    }
    let mut col_start = after_table + 1;
    if tokens.get(col_start).is_some_and(|t| t.is_kw("COLUMN")) {
        col_start += 1;
    }
    let rest = &tokens[col_start..];
    if rest.is_empty() {
        return Err(format!(
            "ALTER TABLE {table_name} ADD missing column definition"
        ));
    }
    let Some((col, fk)) = parse_column_def(raw_sql, rest, citation) else {
        return Err(format!(
            "failed to parse ALTER TABLE {table_name} ADD COLUMN"
        ));
    };
    Ok(Some((table_name, col, fk)))
}

fn normalize_ws(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}
