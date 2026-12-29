//! Repo-confined, anti-spoofing citation anchors for SQLite / SQL schema and
//! migration contracts (issue #221).
//!
//! Reuses [`CitationReader`] for path confinement, symlink-escape rejection,
//! normalization, and the 16-line anti-gaming span cap, then strips comments
//! across the full file before verifying that cited spans actually declare or
//! configure the target table, column, index, foreign key, migration ledger,
//! or PRAGMA.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::core::citation::{CitationFacts, DropReason};
use crate::core::fragment::Citation;
use crate::core::sqlite_contract::{
    SqliteContractDoc, SqliteJournalMode, SqlitePragmaDoc, SqliteSynchronousMode,
};

use super::verify_content::check_range_and_snippet;
use super::{CitationError, CitationFailure, CitationReader};

/// Target element to verify against a cited `.sql` migration or source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqliteAnchorTarget {
    /// `CREATE TABLE` / `ALTER TABLE` (or source constant/SQL literal) for `name`.
    Table { name: String },
    /// Column `name` on `table`.
    Column { table: String, name: String },
    /// `CREATE [UNIQUE] INDEX` for `name`.
    Index { name: String },
    /// `REFERENCES <ref_table>` foreign key target.
    ForeignKey { ref_table: String },
    /// Migration ledger table name (e.g. `keel_schema_migrations`).
    MigrationLedger { table_name: String },
    /// Required SQLite PRAGMAs (`journal_mode`, `synchronous`, `foreign_keys`, `busy_timeout`).
    Pragma {
        journal_mode: Option<SqliteJournalMode>,
        synchronous: Option<SqliteSynchronousMode>,
        foreign_keys_on: Option<bool>,
        busy_timeout_min_ms: Option<u64>,
    },
}

impl SqliteAnchorTarget {
    /// Construct a [`SqliteAnchorTarget::Pragma`] matching a [`SqlitePragmaDoc`].
    #[must_use]
    pub const fn from_pragma_doc(doc: &SqlitePragmaDoc) -> Self {
        Self::Pragma {
            journal_mode: Some(doc.journal_mode),
            synchronous: Some(doc.synchronous),
            foreign_keys_on: Some(doc.foreign_keys_on),
            busy_timeout_min_ms: if doc.busy_timeout_min_ms > 0 {
                Some(doc.busy_timeout_min_ms)
            } else {
                None
            },
        }
    }
}

/// Error constructing a confined reader for SQLite citation verification.
#[derive(Debug)]
pub struct SqliteAnchorError(pub CitationError);

impl fmt::Display for SqliteAnchorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for SqliteAnchorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl From<CitationError> for SqliteAnchorError {
    fn from(err: CitationError) -> Self {
        Self(err)
    }
}

/// Outcome of verifying one SQLite citation against a repository file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqliteCitationCheck {
    pub facts: CitationFacts,
    pub failure: Option<CitationFailure>,
}

impl SqliteCitationCheck {
    #[must_use]
    pub const fn passed(&self) -> bool {
        self.facts.all()
    }

    #[must_use]
    pub fn drop_reason(&self) -> Option<DropReason> {
        self.failure.as_ref().map(CitationFailure::drop_reason)
    }

    fn failed(facts: CitationFacts, failure: CitationFailure) -> Self {
        Self {
            facts,
            failure: Some(failure),
        }
    }
}

/// Aggregated verification result across every element of a [`SqliteContractDoc`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SqliteContractCitationReport {
    pub required: Vec<String>,
    pub covered: Vec<String>,
    pub stale: Vec<String>,
    pub failures: Vec<SqliteElementCitationFailure>,
}

/// One element citation failure reported by [`verify_sqlite_contract_citations`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteElementCitationFailure {
    pub element: String,
    pub file: String,
    pub start_line: u32,
    pub end_line: u32,
    pub reason: String,
}

/// Read a repo-confined UTF-8 file using [`CitationReader::load_source`],
/// rejecting absolute paths, `..`, escaping symlinks, and non-regular files.
pub fn read_confined_sqlite_file(repo_root: &Path, cited: &str) -> Result<String, String> {
    let reader = CitationReader::new(repo_root).map_err(|e| e.to_string())?;
    let cached = reader.load_source(cited).map_err(|f| f.to_string())?;
    String::from_utf8(cached.content.clone())
        .map_err(|e| format!("file {cited:?} is not valid UTF-8: {e}"))
}

/// Verify a single SQLite citation against `repo_root`.
pub fn verify_sqlite_citation(
    repo_root: &Path,
    citation: &Citation,
    target: &SqliteAnchorTarget,
) -> Result<SqliteCitationCheck, SqliteAnchorError> {
    let reader = CitationReader::new(repo_root)?;
    Ok(verify_sqlite_citation_with_reader(
        &reader, citation, target,
    ))
}

/// Verify a single SQLite citation using an existing confined [`CitationReader`].
#[must_use]
pub fn verify_sqlite_citation_with_reader(
    reader: &CitationReader,
    citation: &Citation,
    target: &SqliteAnchorTarget,
) -> SqliteCitationCheck {
    let cached = match reader.load_source(&citation.file) {
        Ok(c) => c,
        Err(failure) => {
            return SqliteCitationCheck::failed(
                CitationFacts {
                    file_exists: false,
                    range_valid: false,
                    span_within_cap: false,
                    snippet_matches: false,
                    anchor_matches: false,
                },
                failure,
            );
        }
    };

    let file_lines: Vec<&[u8]> = cached.normalized.iter().map(Vec::as_slice).collect();
    if let Err(check) = check_range_and_snippet(citation, &file_lines, true) {
        return SqliteCitationCheck {
            facts: check.facts,
            failure: check.failure,
        };
    }

    let is_sql = is_sql_path(&cached.resolved);
    let is_prose = is_prose_doc_path(&cached.resolved);
    let full_text = String::from_utf8_lossy(&cached.content);
    let masked = if is_sql {
        strip_sql_comments(&full_text)
    } else {
        strip_code_comments(&full_text)
    };
    let span = slice_lines(&masked, citation.start_line, citation.end_line);
    let anchor_matches = if is_sql {
        sql_anchor_matches(&span, target)
    } else if is_prose {
        // Prose documentation (e.g. README.md backticks) must never anchor
        // SQLite schema elements.
        false
    } else {
        source_anchor_matches(&span, target)
    };

    SqliteCitationCheck {
        facts: CitationFacts {
            file_exists: true,
            range_valid: true,
            span_within_cap: true,
            snippet_matches: true,
            anchor_matches,
        },
        failure: if anchor_matches {
            None
        } else {
            Some(CitationFailure::AnchorMismatch)
        },
    }
}

/// Verify all citations in `doc` against `repo_root`.
pub fn verify_sqlite_contract_citations(
    repo_root: &Path,
    doc: &SqliteContractDoc,
) -> Result<SqliteContractCitationReport, SqliteAnchorError> {
    let reader = CitationReader::new(repo_root)?;
    let mut report = SqliteContractCitationReport {
        required: doc.evidence_keys(),
        covered: Vec::new(),
        stale: Vec::new(),
        failures: Vec::new(),
    };

    let mut check_element = |key: String, citations: &[Citation], target: &SqliteAnchorTarget| {
        if citations.is_empty() {
            return;
        }
        let mut all_ok = true;
        for c in citations {
            let res = verify_sqlite_citation_with_reader(&reader, c, target);
            if !res.passed() {
                all_ok = false;
                report.failures.push(SqliteElementCitationFailure {
                    element: key.clone(),
                    file: c.file.clone(),
                    start_line: c.start_line,
                    end_line: c.end_line,
                    reason: res
                        .failure
                        .as_ref()
                        .map_or_else(|| "verification failed".to_owned(), ToString::to_string),
                });
            }
        }
        if all_ok {
            report.covered.push(key);
        } else {
            report.stale.push(key);
        }
    };

    for table in &doc.tables {
        check_element(
            format!("table:{}", table.name),
            &table.citations,
            &SqliteAnchorTarget::Table {
                name: table.name.clone(),
            },
        );
        for col in &table.columns {
            if !col.citations.is_empty() {
                check_element(
                    format!("column:{}.{}", table.name, col.name),
                    &col.citations,
                    &SqliteAnchorTarget::Column {
                        table: table.name.clone(),
                        name: col.name.clone(),
                    },
                );
            }
        }
        for idx in &table.indexes {
            check_element(
                format!("index:{}.{}", table.name, idx.name),
                &idx.citations,
                &SqliteAnchorTarget::Index {
                    name: idx.name.clone(),
                },
            );
        }
        for fk in &table.foreign_keys {
            check_element(
                format!(
                    "fk:{}({}).{}",
                    table.name,
                    fk.from_cols.join(","),
                    fk.ref_table
                ),
                &fk.citations,
                &SqliteAnchorTarget::ForeignKey {
                    ref_table: fk.ref_table.clone(),
                },
            );
        }
    }
    if let Some(ledger) = &doc.ledger {
        check_element(
            "ledger".to_owned(),
            &ledger.citations,
            &SqliteAnchorTarget::MigrationLedger {
                table_name: ledger.table_name.clone(),
            },
        );
    }
    if let Some(pragmas) = &doc.pragmas {
        // Each pragma citation proves at least one PRAGMA directive (a store often
        // sets journal_mode, synchronous, foreign_keys, busy_timeout on separate lines).
        if !pragmas.citations.is_empty() {
            let mut all_ok = true;
            for c in &pragmas.citations {
                let any_pragma_target = SqliteAnchorTarget::Pragma {
                    journal_mode: None,
                    synchronous: None,
                    foreign_keys_on: None,
                    busy_timeout_min_ms: None,
                };
                let res = verify_sqlite_citation_with_reader(&reader, c, &any_pragma_target);
                if !res.passed() {
                    all_ok = false;
                    report.failures.push(SqliteElementCitationFailure {
                        element: "pragmas".to_owned(),
                        file: c.file.clone(),
                        start_line: c.start_line,
                        end_line: c.end_line,
                        reason: res
                            .failure
                            .as_ref()
                            .map_or_else(|| "verification failed".to_owned(), ToString::to_string),
                    });
                }
            }
            if all_ok {
                report.covered.push("pragmas".to_owned());
            } else {
                report.stale.push("pragmas".to_owned());
            }
        }
    }

    report.covered.sort();
    report.covered.dedup();
    report.stale.sort();
    report.stale.dedup();
    Ok(report)
}

fn is_sql_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "sql" | "sqlite" | "ddl"))
}

fn is_prose_doc_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "md" | "markdown" | "txt" | "rst" | "adoc"
            )
        })
}

fn slice_lines(text: &str, start_line: u32, end_line: u32) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let start = (start_line as usize).saturating_sub(1);
    let end = (end_line as usize).min(lines.len());
    if start >= end {
        return String::new();
    }
    lines[start..end]
        .iter()
        .map(|l| l.trim_end_matches('\r'))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Strip `--` line comments and `/* ... */` block comments from SQL while
/// preserving line count, string literals, and quoted identifiers.
fn strip_sql_comments(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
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
            while i + 1 < bytes.len() {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            if i == bytes.len() - 1 {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            out.push(quote as char);
            i += 1;
            while i < bytes.len() {
                let ch = input[i..].chars().next().unwrap_or(' ');
                out.push(ch);
                i += ch.len_utf8();
                if ch == quote as char {
                    if i < bytes.len() && bytes[i] == quote {
                        out.push(quote as char);
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Strip `//` line comments and `/* ... */` block comments from Go/Rust/Blood/JS
/// source files while preserving line count and quoted string literals.
fn strip_code_comments(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            if i == bytes.len() - 1 {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if b == b'"' || b == b'`' {
            let quote = b;
            out.push(quote as char);
            i += 1;
            while i < bytes.len() {
                let ch = input[i..].chars().next().unwrap_or(' ');
                if quote == b'"' && ch == '\\' && i + 1 < bytes.len() {
                    out.push(ch);
                    i += 1;
                    let esc = input[i..].chars().next().unwrap_or(' ');
                    out.push(esc);
                    i += esc.len_utf8();
                    continue;
                }
                out.push(ch);
                i += ch.len_utf8();
                if ch == quote as char {
                    break;
                }
            }
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Strip single-quoted string literals from SQL text (replacing contents with
/// spaces) so anti-spoofing prevents prose inside `'...'` from anchoring DDL.
fn strip_sql_string_literals(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            out.push(' ');
            i += 1;
            while i < bytes.len() {
                let ch = sql[i..].chars().next().unwrap_or(' ');
                if ch == '\n' {
                    out.push('\n');
                }
                i += ch.len_utf8();
                if ch == '\'' {
                    if i < bytes.len() && bytes[i] == b'\'' {
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            out.push(' ');
            continue;
        }
        let ch = sql[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn sql_anchor_matches(span: &str, target: &SqliteAnchorTarget) -> bool {
    let normalized = strip_sql_string_literals(span).to_ascii_lowercase();
    let tokens = sql_ident_tokens(&normalized);
    match target {
        SqliteAnchorTarget::Table { name } => {
            let n = name.to_ascii_lowercase();
            has_create_or_alter_table(&tokens, &n)
        }
        SqliteAnchorTarget::Column { name, .. } => {
            let n = name.to_ascii_lowercase();
            tokens.iter().any(|t| t == &n)
        }
        SqliteAnchorTarget::Index { name } => {
            let n = name.to_ascii_lowercase();
            has_create_index(&tokens, &n)
        }
        SqliteAnchorTarget::ForeignKey { ref_table } => {
            let n = ref_table.to_ascii_lowercase();
            has_references_table(&tokens, &n)
        }
        SqliteAnchorTarget::MigrationLedger { table_name } => {
            let n = table_name.to_ascii_lowercase();
            has_create_or_alter_table(&tokens, &n) || has_table_dml(&tokens, &n)
        }
        SqliteAnchorTarget::Pragma {
            journal_mode,
            synchronous,
            foreign_keys_on,
            busy_timeout_min_ms,
        } => {
            let raw_lower = span.to_ascii_lowercase();
            pragma_span_matches(
                &raw_lower,
                *journal_mode,
                *synchronous,
                *foreign_keys_on,
                *busy_timeout_min_ms,
            )
        }
    }
}

fn source_anchor_matches(span: &str, target: &SqliteAnchorTarget) -> bool {
    let literals = extract_source_string_literals(span);
    if literals.is_empty() {
        return false;
    }
    let joined_lower = literals.join("\n").to_ascii_lowercase();
    let tokens = sql_ident_tokens(&joined_lower);
    match target {
        SqliteAnchorTarget::Table { name }
        | SqliteAnchorTarget::MigrationLedger { table_name: name } => {
            let n = name.to_ascii_lowercase();
            literals
                .iter()
                .any(|lit| lit.trim().eq_ignore_ascii_case(&n))
                || has_create_or_alter_table(&tokens, &n)
                || has_table_dml(&tokens, &n)
                || contains_bounded_ci(&joined_lower, &n)
        }
        SqliteAnchorTarget::Column { name, .. } => {
            let n = name.to_ascii_lowercase();
            contains_bounded_ci(&joined_lower, &n)
        }
        SqliteAnchorTarget::Index { name } => {
            let n = name.to_ascii_lowercase();
            has_create_index(&tokens, &n)
                || literals
                    .iter()
                    .any(|lit| lit.trim().eq_ignore_ascii_case(&n))
        }
        SqliteAnchorTarget::ForeignKey { ref_table } => {
            let n = ref_table.to_ascii_lowercase();
            has_references_table(&tokens, &n)
        }
        SqliteAnchorTarget::Pragma {
            journal_mode,
            synchronous,
            foreign_keys_on,
            busy_timeout_min_ms,
        } => pragma_span_matches(
            &joined_lower,
            *journal_mode,
            *synchronous,
            *foreign_keys_on,
            *busy_timeout_min_ms,
        ),
    }
}

fn extract_source_string_literals(input: &str) -> Vec<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' || b == b'`' {
            let quote = b;
            i += 1;
            let mut val = String::new();
            while i < bytes.len() {
                let ch = input[i..].chars().next().unwrap_or(' ');
                if quote == b'"' && ch == '\\' && i + 1 < bytes.len() {
                    i += 1;
                    let esc = input[i..].chars().next().unwrap_or(' ');
                    val.push(esc);
                    i += esc.len_utf8();
                    continue;
                }
                i += ch.len_utf8();
                if ch == quote as char {
                    break;
                }
                val.push(ch);
            }
            out.push(val);
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        i += ch.len_utf8();
    }
    out
}

fn sql_ident_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '$' {
            cur.push(ch);
        } else {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            if ch == '.' {
                tokens.push(".".to_owned());
            }
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn match_object_name(tokens: &[String], idx: usize, target: &str) -> bool {
    let Some(first) = tokens.get(idx) else {
        return false;
    };
    if tokens.get(idx + 1).is_some_and(|t| t == ".") {
        return tokens.get(idx + 2).is_some_and(|t| t == target);
    }
    first == target
}

fn has_create_or_alter_table(tokens: &[String], target: &str) -> bool {
    for i in 0..tokens.len() {
        if tokens[i] == "create" {
            let mut j = i + 1;
            if tokens
                .get(j)
                .is_some_and(|t| t == "temp" || t == "temporary")
            {
                j += 1;
            }
            if tokens.get(j).is_some_and(|t| t == "table") {
                j += 1;
                if tokens.get(j).is_some_and(|t| t == "if")
                    && tokens.get(j + 1).is_some_and(|t| t == "not")
                    && tokens.get(j + 2).is_some_and(|t| t == "exists")
                {
                    j += 3;
                }
                if match_object_name(tokens, j, target) {
                    return true;
                }
            }
        }
        if tokens[i] == "alter"
            && tokens.get(i + 1).is_some_and(|t| t == "table")
            && match_object_name(tokens, i + 2, target)
        {
            return true;
        }
    }
    false
}

fn has_create_index(tokens: &[String], target: &str) -> bool {
    for i in 0..tokens.len() {
        if tokens[i] == "create" {
            let mut j = i + 1;
            if tokens.get(j).is_some_and(|t| t == "unique") {
                j += 1;
            }
            if tokens.get(j).is_some_and(|t| t == "index") {
                j += 1;
                if tokens.get(j).is_some_and(|t| t == "if")
                    && tokens.get(j + 1).is_some_and(|t| t == "not")
                    && tokens.get(j + 2).is_some_and(|t| t == "exists")
                {
                    j += 3;
                }
                if match_object_name(tokens, j, target) {
                    return true;
                }
            }
        }
    }
    false
}

fn has_references_table(tokens: &[String], target: &str) -> bool {
    for i in 0..tokens.len() {
        if tokens[i] == "references" && match_object_name(tokens, i + 1, target) {
            return true;
        }
    }
    false
}

fn has_table_dml(tokens: &[String], target: &str) -> bool {
    for i in 0..tokens.len() {
        if (tokens[i] == "into" || tokens[i] == "from") && match_object_name(tokens, i + 1, target)
        {
            return true;
        }
    }
    false
}

fn pragma_span_matches(
    lower: &str,
    journal_mode: Option<SqliteJournalMode>,
    synchronous: Option<SqliteSynchronousMode>,
    foreign_keys_on: Option<bool>,
    busy_timeout_min_ms: Option<u64>,
) -> bool {
    let any_required = journal_mode.is_none()
        && synchronous.is_none()
        && foreign_keys_on.is_none()
        && busy_timeout_min_ms.is_none();
    if any_required {
        return lower.contains("journal_mode")
            || lower.contains("synchronous")
            || lower.contains("foreign_keys")
            || lower.contains("busy_timeout");
    }
    if let Some(jm) = journal_mode
        && !(lower.contains("journal_mode") && contains_bounded_ci(lower, jm.as_str()))
    {
        return false;
    }
    if let Some(sync) = synchronous {
        let code = match sync {
            SqliteSynchronousMode::Off => "0",
            SqliteSynchronousMode::Normal => "1",
            SqliteSynchronousMode::Full => "2",
            SqliteSynchronousMode::Extra => "3",
        };
        if !(lower.contains("synchronous")
            && (contains_bounded_ci(lower, sync.as_str()) || contains_bounded_ci(lower, code)))
        {
            return false;
        }
    }
    if let Some(fk) = foreign_keys_on {
        let expected = if fk {
            contains_bounded_ci(lower, "on")
                || contains_bounded_ci(lower, "1")
                || contains_bounded_ci(lower, "true")
        } else {
            contains_bounded_ci(lower, "off")
                || contains_bounded_ci(lower, "0")
                || contains_bounded_ci(lower, "false")
        };
        if !(lower.contains("foreign_keys") && expected) {
            return false;
        }
    }
    if let Some(min_ms) = busy_timeout_min_ms
        && !(lower.contains("busy_timeout") && contains_bounded_ci(lower, &min_ms.to_string()))
    {
        return false;
    }
    true
}

fn contains_bounded_ci(haystack_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return false;
    }
    let bytes = haystack_lower.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = haystack_lower[from..].find(needle_lower) {
        let start = from + rel;
        let end = start + needle_lower.len();
        let left_ok = start == 0
            || !haystack_lower[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let right_ok = end == bytes.len()
            || !haystack_lower[end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        if left_ok && right_ok {
            return true;
        }
        let next = haystack_lower[start..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        from = start + next;
    }
    false
}
