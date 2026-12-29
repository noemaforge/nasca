//! Repo-confined, anti-spoofing citation anchors for SQLite / SQL schema and
//! migration contracts (issue #221).
//!
//! Reuses [`CitationReader`] for path confinement, symlink-escape rejection,
//! normalization, and the 16-line anti-gaming span cap, strips comments using
//! language-aware rules (including `#` comments, char literals, and raw
//! strings), rejects non-code prose/doc families, and verifies that cited
//! spans actually declare or configure the target table, column, index, foreign
//! key, migration ledger, or PRAGMA values.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::core::citation::{CitationFacts, DropReason};
use crate::core::fragment::Citation;
use crate::core::lexical::Family;
use crate::core::sqlite_contract::{
    SqliteContractDoc, SqliteJournalMode, SqlitePragmaDoc, SqliteSynchronousMode,
    model_synchronous_rank,
};

use super::verify_content::check_range_and_snippet;
use super::{AnchorLanguage, CitationError, CitationFailure, CitationReader, anchor_language};

/// Target element to verify against a cited `.sql` migration or source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqliteAnchorTarget {
    /// `CREATE TABLE` / `ALTER TABLE` (or exact source identifier binding) for `name`.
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
    let Some((span, is_sql)) = load_masked_span(reader, citation) else {
        // Re-run confined check to preserve exact CitationFailure reason.
        return failure_for_citation(reader, citation);
    };

    let anchor_matches = if is_sql {
        sql_anchor_matches(&span, target)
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

fn load_masked_span(reader: &CitationReader, citation: &Citation) -> Option<(String, bool)> {
    let cached = reader.load_source(&citation.file).ok()?;
    let file_lines: Vec<&[u8]> = cached.normalized.iter().map(Vec::as_slice).collect();
    if check_range_and_snippet(citation, &file_lines, true).is_err() {
        return None;
    }
    let is_sql = is_sql_path(&cached.resolved);
    if !is_sql && !is_allowed_source_language(anchor_language(&cached.resolved)) {
        return None;
    }
    let full_text = String::from_utf8_lossy(&cached.content);
    let masked = if is_sql {
        strip_sql_comments(&full_text)
    } else {
        let lang = anchor_language(&cached.resolved);
        strip_code_comments(&full_text, uses_hash_comments(lang))
    };
    let span = slice_lines(&masked, citation.start_line, citation.end_line);
    Some((span, is_sql))
}

fn failure_for_citation(reader: &CitationReader, citation: &Citation) -> SqliteCitationCheck {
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
    // Unsupported prose/non-code file family fails closed as AnchorMismatch.
    SqliteCitationCheck::failed(
        CitationFacts {
            file_exists: true,
            range_valid: true,
            span_within_cap: true,
            snippet_matches: true,
            anchor_matches: false,
        },
        CitationFailure::AnchorMismatch,
    )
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
    if let Some(pragmas) = &doc.pragmas
        && !pragmas.citations.is_empty()
    {
        verify_pragma_citations(&reader, pragmas, &mut report);
    }

    report.covered.sort();
    report.covered.dedup();
    report.stale.sort();
    report.stale.dedup();
    Ok(report)
}

fn verify_pragma_citations(
    reader: &CitationReader,
    pragmas: &SqlitePragmaDoc,
    report: &mut SqliteContractCitationReport,
) {
    let any_pragma = SqliteAnchorTarget::Pragma {
        journal_mode: None,
        synchronous: None,
        foreign_keys_on: None,
        busy_timeout_min_ms: None,
    };
    let mut all_ok = true;
    let mut observed_jm: Option<SqliteJournalMode> = None;
    let mut observed_sync: Option<SqliteSynchronousMode> = None;
    let mut observed_fk: Option<bool> = None;
    let mut observed_busy: Option<u64> = None;

    for c in &pragmas.citations {
        let Some((span, is_sql)) = load_masked_span(reader, c) else {
            all_ok = false;
            let fail = failure_for_citation(reader, c);
            report.failures.push(SqliteElementCitationFailure {
                element: "pragmas".to_owned(),
                file: c.file.clone(),
                start_line: c.start_line,
                end_line: c.end_line,
                reason: fail
                    .failure
                    .as_ref()
                    .map_or_else(|| "verification failed".to_owned(), ToString::to_string),
            });
            continue;
        };
        let directive_ok = if is_sql {
            sql_anchor_matches(&span, &any_pragma)
        } else {
            source_anchor_matches(&span, &any_pragma)
        };
        if !directive_ok {
            all_ok = false;
            report.failures.push(SqliteElementCitationFailure {
                element: "pragmas".to_owned(),
                file: c.file.clone(),
                start_line: c.start_line,
                end_line: c.end_line,
                reason: "citation does not contain a PRAGMA directive outside string literals"
                    .to_owned(),
            });
            continue;
        }
        let text_for_extract = if is_sql {
            strip_sql_string_literals(&span)
        } else {
            extract_source_string_literals(&span).join("\n")
        };
        let parsed = extract_pragma_values(&text_for_extract);
        if let Some(jm) = parsed.journal_mode {
            observed_jm = Some(jm);
        }
        if let Some(s) = parsed.synchronous {
            observed_sync = Some(s);
        }
        if let Some(fk) = parsed.foreign_keys_on {
            observed_fk = Some(fk);
        }
        if let Some(ms) = parsed.busy_timeout_ms {
            observed_busy = Some(observed_busy.map_or(ms, |prev| prev.max(ms)));
        }
    }

    // Collectively verify that the cited PRAGMA directives satisfy the contract values.
    let mut missing = Vec::new();
    if observed_jm != Some(pragmas.journal_mode) {
        missing.push(format!("journal_mode={}", pragmas.journal_mode.as_str()));
    }
    if observed_sync.is_none_or(|s| {
        model_synchronous_rank(s.to_model())
            < model_synchronous_rank(pragmas.synchronous.to_model())
    }) {
        missing.push(format!("synchronous>={}", pragmas.synchronous.as_str()));
    }
    if pragmas.foreign_keys_on && observed_fk != Some(true) {
        missing.push("foreign_keys=on".to_owned());
    }
    if pragmas.busy_timeout_min_ms > 0
        && observed_busy.is_none_or(|ms| ms < pragmas.busy_timeout_min_ms)
    {
        missing.push(format!("busy_timeout>={}", pragmas.busy_timeout_min_ms));
    }

    if !missing.is_empty() {
        all_ok = false;
        let first = &pragmas.citations[0];
        report.failures.push(SqliteElementCitationFailure {
            element: "pragmas".to_owned(),
            file: first.file.clone(),
            start_line: first.start_line,
            end_line: first.end_line,
            reason: format!(
                "cited PRAGMAs do not satisfy contract requirements: {}",
                missing.join(", ")
            ),
        });
    }

    if all_ok {
        report.covered.push("pragmas".to_owned());
    } else {
        report.stale.push("pragmas".to_owned());
    }
}

fn is_sql_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "sql" | "sqlite" | "ddl"))
}

/// Strict allowlist of source code languages eligible for non-SQL citation anchoring.
/// Rejects prose, markup, config, JSON, and unknown/extensionless files fail-closed.
fn is_allowed_source_language(language: AnchorLanguage) -> bool {
    matches!(
        language,
        AnchorLanguage::Go
            | AnchorLanguage::Rust
            | AnchorLanguage::JavaScript
            | AnchorLanguage::Python
            | AnchorLanguage::Other(
                Family::Blood
                    | Family::CLike
                    | Family::Cpp
                    | Family::Csharp
                    | Family::Dlang
                    | Family::Vlang
                    | Family::CNested
                    | Family::Swift
                    | Family::Groovy
                    | Family::Dart
                    | Family::Zig
                    | Family::Gleam
                    | Family::Php
                    | Family::Ruby
                    | Family::Elixir
                    | Family::Haskell
                    | Family::Lua
                    | Family::Ocaml
                    | Family::Fsharp
            )
    )
}

fn uses_hash_comments(language: AnchorLanguage) -> bool {
    matches!(
        language,
        AnchorLanguage::Python | AnchorLanguage::Other(Family::Php | Family::Ruby | Family::Elixir)
    )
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

/// Strip `//` line comments, `/* ... */` block comments, and (for Python/Ruby/PHP/Elixir)
/// `#` line comments while preserving line count, string literals, and char literals.
fn strip_code_comments(input: &str, hash_comments: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if hash_comments && b == b'#' {
            // Preserve Rust-style line attributes isn't needed for hash-comment langs,
            // except PHP `#[Attr]`. Skip `#` to EOL safely.
            if !(i + 1 < bytes.len() && bytes[i + 1] == b'[') {
                i += 1;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
        }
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
        // Preserve char literals like `'"'` so they do not open a fake string.
        if b == b'\'' && !hash_comments {
            out.push('\'');
            i += 1;
            while i < bytes.len() {
                let ch = input[i..].chars().next().unwrap_or(' ');
                if ch == '\\' && i + 1 < bytes.len() {
                    out.push(ch);
                    i += 1;
                    let esc = input[i..].chars().next().unwrap_or(' ');
                    out.push(esc);
                    i += esc.len_utf8();
                    continue;
                }
                out.push(ch);
                i += ch.len_utf8();
                if ch == '\'' || ch == '\n' {
                    break;
                }
            }
            continue;
        }
        if b == b'"' || b == b'`' || (hash_comments && b == b'\'') {
            let quote = b;
            out.push(quote as char);
            i += 1;
            while i < bytes.len() {
                let ch = input[i..].chars().next().unwrap_or(' ');
                if quote != b'`' && ch == '\\' && i + 1 < bytes.len() {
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
/// spaces) so anti-spoofing prevents prose inside `'...'` from anchoring DDL
/// or PRAGMA directives.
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
    let stripped = strip_sql_string_literals(span);
    let normalized = stripped.to_ascii_lowercase();
    let tokens = sql_ident_tokens(&normalized);
    match target {
        SqliteAnchorTarget::Table { name } => {
            has_create_or_alter_table(&tokens, &name.to_ascii_lowercase())
        }
        SqliteAnchorTarget::Column { name, .. } => {
            let n = name.to_ascii_lowercase();
            tokens.iter().any(|t| t == &n)
        }
        SqliteAnchorTarget::Index { name } => has_create_index(&tokens, &name.to_ascii_lowercase()),
        SqliteAnchorTarget::ForeignKey { ref_table } => {
            has_references_table(&tokens, &ref_table.to_ascii_lowercase())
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
        } => pragma_values_match(
            &stripped,
            *journal_mode,
            *synchronous,
            *foreign_keys_on,
            *busy_timeout_min_ms,
        ),
    }
}

fn is_log_or_print_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("log.")
        || lower.contains("logger.")
        || lower.contains("logging.")
        || lower.contains("fmt.print")
        || lower.contains("println!")
        || lower.contains("eprintln!")
        || lower.contains("console.")
        || lower.contains("print(")
}

fn source_anchor_matches(span: &str, target: &SqliteAnchorTarget) -> bool {
    // Reject literals that appear only inside logging/printing calls.
    let code_lines: Vec<&str> = span
        .split('\n')
        .filter(|line| !is_log_or_print_line(line))
        .collect();
    let filtered = code_lines.join("\n");
    let literals = extract_source_string_literals(&filtered);
    if literals.is_empty() {
        return false;
    }
    let joined = literals.join("\n");
    let joined_lower = joined.to_ascii_lowercase();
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
        }
        SqliteAnchorTarget::Column { name, .. } => {
            let n = name.to_ascii_lowercase();
            let has_sql_kw = tokens.iter().any(|t| {
                matches!(
                    t.as_str(),
                    "select"
                        | "insert"
                        | "update"
                        | "create"
                        | "alter"
                        | "where"
                        | "index"
                        | "references"
                        | "table"
                )
            });
            literals
                .iter()
                .any(|lit| lit.trim().eq_ignore_ascii_case(&n))
                || (has_sql_kw && tokens.iter().any(|t| t == &n))
        }
        SqliteAnchorTarget::Index { name } => {
            let n = name.to_ascii_lowercase();
            has_create_index(&tokens, &n)
                || literals
                    .iter()
                    .any(|lit| lit.trim().eq_ignore_ascii_case(&n))
        }
        SqliteAnchorTarget::ForeignKey { ref_table } => {
            has_references_table(&tokens, &ref_table.to_ascii_lowercase())
        }
        SqliteAnchorTarget::Pragma {
            journal_mode,
            synchronous,
            foreign_keys_on,
            busy_timeout_min_ms,
        } => pragma_values_match(
            &joined,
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
        if b == b'\'' && i + 2 < bytes.len() && bytes[i + 2] == b'\'' {
            // Skip single-character literals such as `'"'`.
            i += 3;
            continue;
        }
        if b == b'"' || b == b'`' || b == b'\'' {
            let quote = b;
            i += 1;
            let mut val = String::new();
            while i < bytes.len() {
                let ch = input[i..].chars().next().unwrap_or(' ');
                if quote != b'`' && ch == '\\' && i + 1 < bytes.len() {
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

#[derive(Default)]
struct ExtractedPragmas {
    any_directive: bool,
    journal_mode: Option<SqliteJournalMode>,
    synchronous: Option<SqliteSynchronousMode>,
    foreign_keys_on: Option<bool>,
    busy_timeout_ms: Option<u64>,
}

/// Extract actual `PRAGMA <key> = <val>` / `PRAGMA <key>(<val>)` / `_pragma=<key>(<val>)`
/// directives from comment- and string-literal-stripped text.
fn extract_pragma_values(text: &str) -> ExtractedPragmas {
    let mut out = ExtractedPragmas::default();
    let tokens = sql_pragma_tokens(text);
    for i in 0..tokens.len() {
        let is_pragma_prefix =
            tokens[i].eq_ignore_ascii_case("pragma") || tokens[i].eq_ignore_ascii_case("_pragma");
        if !is_pragma_prefix {
            continue;
        }
        let mut j = i + 1;
        if tokens.get(j).is_some_and(|t| t == "=") {
            j += 1;
        }
        let Some(key_tok) = tokens.get(j) else {
            continue;
        };
        let (key, val_start) = if tokens.get(j + 1).is_some_and(|t| t == ".") {
            let Some(unqual) = tokens.get(j + 2) else {
                continue;
            };
            (unqual.to_ascii_lowercase(), j + 3)
        } else {
            (key_tok.to_ascii_lowercase(), j + 1)
        };
        if !matches!(
            key.as_str(),
            "journal_mode" | "synchronous" | "foreign_keys" | "busy_timeout"
        ) {
            continue;
        }
        let Some(sep) = tokens.get(val_start) else {
            continue;
        };
        if sep != "=" && sep != "(" {
            continue;
        }
        let Some(val) = tokens.get(val_start + 1) else {
            continue;
        };
        out.any_directive = true;
        match key.as_str() {
            "journal_mode" => out.journal_mode = SqliteJournalMode::parse(val),
            "synchronous" => out.synchronous = SqliteSynchronousMode::parse(val),
            "foreign_keys" => {
                out.foreign_keys_on = match val.to_ascii_uppercase().as_str() {
                    "1" | "ON" | "TRUE" | "YES" => Some(true),
                    "0" | "OFF" | "FALSE" | "NO" => Some(false),
                    _ => None,
                };
            }
            "busy_timeout" => out.busy_timeout_ms = val.parse::<u64>().ok(),
            _ => {}
        }
    }
    out
}

fn pragma_values_match(
    text: &str,
    journal_mode: Option<SqliteJournalMode>,
    synchronous: Option<SqliteSynchronousMode>,
    foreign_keys_on: Option<bool>,
    busy_timeout_min_ms: Option<u64>,
) -> bool {
    let parsed = extract_pragma_values(text);
    if !parsed.any_directive {
        return false;
    }
    if let Some(req_jm) = journal_mode
        && parsed.journal_mode != Some(req_jm)
    {
        return false;
    }
    if let Some(req_sync) = synchronous
        && parsed.synchronous.is_none_or(|obs| {
            model_synchronous_rank(obs.to_model()) < model_synchronous_rank(req_sync.to_model())
        })
    {
        return false;
    }
    if let Some(req_fk) = foreign_keys_on
        && parsed.foreign_keys_on != Some(req_fk)
    {
        return false;
    }
    if let Some(min_ms) = busy_timeout_min_ms
        && parsed.busy_timeout_ms.is_none_or(|ms| ms < min_ms)
    {
        return false;
    }
    true
}

fn sql_pragma_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '$' {
            cur.push(ch);
        } else {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            if matches!(ch, '=' | '(' | ')' | '.') {
                tokens.push(ch.to_string());
            }
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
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
