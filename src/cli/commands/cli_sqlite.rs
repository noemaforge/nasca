//! CLI handlers for SQLite contract commands (issue #221):
//! - `nasca register-sqlite`
//! - `nasca port compare-sqlite`
//! - `nasca port brief --profile sqlite`
//! - `nasca changes --profile sqlite-port`

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::args::{ChangesArgs, PortBriefArgs, PortCompareSqliteArgs, RegisterSqliteArgs};
use super::error::CliError;
use super::handlers::write_stdout;
use crate::core::port_gate::{PORT_EXIT_EVIDENCE_MISSING, PortFailureClass, PortFlags};
use crate::core::sqlite_contract::{
    SQLITE_CONTRACT_VERSION, SQLITE_FINGERPRINT_VERSION, SqliteContractDoc, SqliteDelta,
    SqliteDocPortEvidence, SqliteJournalMode, SqliteLedgerMatchMode, SqliteMigrationLedgerDoc,
    SqlitePortBriefManifest, SqlitePragmaDoc, SqliteSynchronousMode, build_sqlite_briefs,
    compare_ledger, diff_sqlite_fingerprints, extract_ddl_from_files, render_sqlite_store_markdown,
    sqlite_contract_fingerprint, sqlite_fingerprint_sha256, sqlite_port_gate,
};
use crate::io::citation_reader::{
    SqliteContractCitationReport, SqliteElementCitationFailure, verify_sqlite_contract_citations,
};
use crate::io::sqlite_probe::{
    SqliteCompareOptions, SqliteCompareReport, SqliteLedgerConfig, SqliteProbeError,
    compare_databases, run_sqlite_probe_plan,
};

/// Output envelope for `nasca register-sqlite`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct RegisterSqliteOutput {
    pub passed: bool,
    pub exit_code: i32,
    pub contract: SqliteContractDoc,
    pub fingerprint_sha256: String,
    pub citation_report: SqliteContractCitationReport,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_path: Option<String>,
}

impl RegisterSqliteOutput {
    pub(super) fn render_human(&self) -> String {
        let status = if self.passed { "PASS" } else { "FAIL" };
        let mut out = format!(
            "SQLite contract {}: {status} (exit {})\n\
             tables: {}, fingerprint: sha256:{}\n\
             citations: covered={}/{} stale={}\n",
            self.contract.name,
            self.exit_code,
            self.contract.tables.len(),
            self.fingerprint_sha256,
            self.citation_report.covered.len(),
            self.citation_report.required.len(),
            self.citation_report.stale.len(),
        );
        for f in &self.citation_report.failures {
            out.push_str(&format!(
                "  - stale {}: {}:{}-{} ({})\n",
                f.element, f.file, f.start_line, f.end_line, f.reason
            ));
        }
        for w in &self.warnings {
            out.push_str(&format!("  warning: {w}\n"));
        }
        if let Some(p) = &self.out_path {
            out.push_str(&format!("wrote {p}\n"));
        }
        out
    }
}

/// Output envelope for `nasca changes --profile sqlite-port`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SqlitePortGateReport {
    pub profile: String,
    pub passed: bool,
    pub exit_code: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_class: Option<PortFailureClass>,
    pub from_contract: String,
    pub to_contract: String,
    pub from_fingerprint_version: u64,
    pub to_fingerprint_version: u64,
    pub from_fingerprint_sha256: String,
    pub to_fingerprint_sha256: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deltas: Vec<SqliteDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ledger_violations: Vec<crate::core::sqlite_contract::SqliteLedgerViolationKind>,
    pub evidence_present: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uncovered_evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale_evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citation_failures: Vec<SqliteElementCitationFailure>,
}

impl SqlitePortGateReport {
    pub(super) fn render_human(&self) -> String {
        let status = if self.passed { "PASS" } else { "FAIL" };
        let mut out = format!(
            "SQLite port gate: {status} (exit {})\n\
             from: {} (v{}, sha256:{})\n\
             to:   {} (v{}, sha256:{})\n",
            self.exit_code,
            self.from_contract,
            self.from_fingerprint_version,
            self.from_fingerprint_sha256,
            self.to_contract,
            self.to_fingerprint_version,
            self.to_fingerprint_sha256,
        );
        if let Some(fc) = self.failure_class {
            out.push_str(&format!("failure_class: {fc:?}\n"));
        }
        out.push_str(&format!("deltas: {}\n", self.deltas.len()));
        for d in &self.deltas {
            out.push_str(&format!("  - {:?}: {:?}\n", d.class, d.target));
        }
        for lv in &self.ledger_violations {
            out.push_str(&format!("  - ledger violation: {lv:?}\n"));
        }
        if !self.evidence_present {
            out.push_str("evidence: missing\n");
        } else {
            out.push_str(&format!(
                "evidence: present (uncovered: {}, stale: {})\n",
                self.uncovered_evidence.len(),
                self.stale_evidence.len()
            ));
            for f in &self.citation_failures {
                out.push_str(&format!(
                    "  - stale {}: {}:{}-{} ({})\n",
                    f.element, f.file, f.start_line, f.end_line, f.reason
                ));
            }
        }
        out
    }
}

/// Output envelope for `nasca port brief --profile sqlite`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SqlitePortBriefOutput {
    pub manifest: SqlitePortBriefManifest,
    pub index_markdown: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_dir: Option<String>,
    pub files_written: usize,
}

pub(super) fn run_register_sqlite(
    repo: &Path,
    args: &RegisterSqliteArgs,
) -> Result<RegisterSqliteOutput, CliError> {
    let (doc, warnings) = if let Some(contract_arg) = &args.contract {
        let path = resolve_path(repo, contract_arg);
        let doc = load_contract_doc(&path)?;
        (doc, Vec::new())
    } else if !args.migrations.is_empty() {
        let mut files = Vec::with_capacity(args.migrations.len());
        for mig in &args.migrations {
            let rel = if mig.is_absolute() {
                mig.strip_prefix(repo)
                    .map_err(|_| {
                        CliError::with_exit_code(
                            "invalid_path",
                            format!(
                                "migration path {} is outside repository root {}",
                                mig.display(),
                                repo.display()
                            ),
                            2,
                        )
                    })?
                    .to_string_lossy()
                    .replace('\\', "/")
            } else {
                mig.to_string_lossy().replace('\\', "/")
            };
            let content = crate::io::citation_reader::read_confined_sqlite_file(repo, &rel)
                .map_err(|err| {
                    CliError::with_exit_code(
                        "invalid_path",
                        format!("migration path {rel:?} rejected: {err}"),
                        2,
                    )
                })?;
            files.push((rel, content));
        }
        let ext = extract_ddl_from_files(&files);
        let ledger = args.ledger_table.as_ref().map(|table_name| {
            let mut citations = Vec::new();
            let mut auto_applied_at = None;
            if let Some(t) = ext
                .tables
                .iter()
                .find(|t| t.name.eq_ignore_ascii_case(table_name))
            {
                citations.extend(t.citations.clone());
                auto_applied_at = t
                    .columns
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case("applied_at"))
                    .map(|c| c.name.clone());
            }
            SqliteMigrationLedgerDoc {
                table_name: table_name.clone(),
                version_col: args.ledger_version_col.clone(),
                applied_at_col: args.ledger_applied_at_col.clone().or(auto_applied_at),
                versions: args.ledger_versions.clone(),
                citations,
            }
        });
        let pragmas = merge_pragma_overrides(ext.pragmas, args)?;
        let doc = SqliteContractDoc {
            version: SQLITE_CONTRACT_VERSION.to_owned(),
            fingerprint_version: SQLITE_FINGERPRINT_VERSION,
            name: args.name.clone(),
            tables: ext.tables,
            ledger,
            pragmas,
        };
        doc.validate()
            .map_err(|e| CliError::with_exit_code("invalid_contract", e, 2))?;
        (doc, ext.warnings)
    } else {
        return Err(CliError::with_exit_code(
            "usage_error",
            "provide either --contract <FILE> or one or more --migration <FILE>",
            2,
        ));
    };

    let citation_report = verify_sqlite_contract_citations(repo, &doc)
        .map_err(|err| CliError::with_exit_code("citation_error", err.to_string(), 1))?;
    let fp = sqlite_contract_fingerprint(&doc);
    let sha = sqlite_fingerprint_sha256(&fp);

    let uncovered = citation_report
        .required
        .iter()
        .any(|r| !citation_report.covered.contains(r));
    let passed = citation_report.stale.is_empty() && !uncovered;
    let exit_code = if passed {
        0
    } else {
        PORT_EXIT_EVIDENCE_MISSING
    };

    let mut out_path = None;
    if let Some(out_arg) = &args.out {
        let target = resolve_path(repo, out_arg);
        atomic_write_json(&target, &doc)?;
        out_path = Some(target.to_string_lossy().into_owned());
    }

    Ok(RegisterSqliteOutput {
        passed,
        exit_code,
        contract: doc,
        fingerprint_sha256: sha,
        citation_report,
        warnings,
        out_path,
    })
}

pub(super) fn run_compare_sqlite(
    repo: &Path,
    args: &PortCompareSqliteArgs,
) -> Result<SqliteCompareReport, CliError> {
    let contract = match &args.contract {
        Some(c) => Some(load_contract_doc(&resolve_path(repo, c))?),
        None => None,
    };
    let ledger_mode = parse_ledger_mode(&args.ledger_mode)?;
    let ledger_cfg = SqliteLedgerConfig {
        table_name: args.ledger_table.clone(),
        version_col: args.ledger_version_col.clone(),
        applied_at_col: args.ledger_applied_at_col.clone(),
    };
    let mut queries = Vec::with_capacity(args.queries.len());
    for raw in &args.queries {
        let Some((name, sql)) = raw.split_once('=') else {
            return Err(CliError::with_exit_code(
                "usage_error",
                format!("invalid --query {raw:?}: expected NAME=SQL"),
                2,
            ));
        };
        queries.push((name.trim().to_owned(), sql.trim().to_owned(), true));
    }
    let options = SqliteCompareOptions {
        contract,
        evidence: None,
        flags: PortFlags::default(),
        ledger_cfg,
        ledger_mode,
        strict_connection_pragmas: args.strict_connection_pragmas,
        queries,
    };

    if let Some(plan_arg) = &args.plan {
        let plan_path = resolve_path(repo, plan_arg);
        run_sqlite_probe_plan(&plan_path, repo, &options).map_err(probe_cli_error)
    } else if let (Some(orig), Some(port)) = (&args.original_db, &args.ported_db) {
        let orig_path = resolve_path(repo, orig);
        let port_path = resolve_path(repo, port);
        compare_databases(&orig_path, &port_path, &options).map_err(probe_cli_error)
    } else {
        Err(CliError::with_exit_code(
            "usage_error",
            "provide either --plan <FILE> or both --original-db <A> and --ported-db <B>",
            2,
        ))
    }
}

pub(super) fn run_port_brief_sqlite(
    repo: &Path,
    args: &PortBriefArgs,
) -> Result<SqlitePortBriefOutput, CliError> {
    let Some(contract_arg) = &args.contract else {
        return Err(CliError::with_exit_code(
            "usage_error",
            "--contract <FILE> is required for --profile sqlite",
            2,
        ));
    };
    let doc = load_contract_doc(&resolve_path(repo, contract_arg))?;
    let manifest = build_sqlite_briefs(&doc);
    let index_markdown = render_sqlite_store_markdown(&manifest);

    let mut files_written = 0usize;
    let mut out_dir = None;
    if let Some(out_arg) = &args.out {
        let dir = resolve_path(repo, out_arg);
        fs::create_dir_all(dir.join("tables")).map_err(|err| {
            CliError::new(
                "io_error",
                format!("failed to create {}: {err}", dir.display()),
            )
        })?;
        atomic_write_json(&dir.join("manifest.json"), &manifest)?;
        files_written += 1;
        write_text_file(&dir.join("README.md"), &index_markdown)?;
        files_written += 1;
        for table in &manifest.tables {
            write_text_file(
                &dir.join("tables").join(format!("{}.md", table.slug)),
                &table.markdown,
            )?;
            files_written += 1;
        }
        out_dir = Some(dir.to_string_lossy().into_owned());
    }

    Ok(SqlitePortBriefOutput {
        manifest,
        index_markdown,
        out_dir,
        files_written,
    })
}

pub(super) fn print_port_brief_sqlite_human(
    output: &SqlitePortBriefOutput,
) -> Result<(), CliError> {
    if let Some(dir) = &output.out_dir {
        write_stdout(&format!(
            "wrote {} file(s) for {} table(s) to {dir}\n",
            output.files_written,
            output.manifest.tables.len()
        ))
    } else {
        write_stdout(&output.index_markdown)
    }
}

pub(super) fn run_changes_sqlite_port(
    repo: &Path,
    args: &ChangesArgs,
) -> Result<SqlitePortGateReport, CliError> {
    let (Some(a_arg), Some(b_arg)) = (&args.contract_a, &args.contract_b) else {
        return Err(CliError::with_exit_code(
            "usage_error",
            "--contract-a <FILE> and --contract-b <FILE> are required for --profile sqlite-port",
            2,
        ));
    };
    let doc_a = load_contract_doc(&resolve_path(repo, a_arg))?;
    let doc_b = load_contract_doc(&resolve_path(repo, b_arg))?;
    let fp_a = sqlite_contract_fingerprint(&doc_a);
    let fp_b = sqlite_contract_fingerprint(&doc_b);
    let sha_a = sqlite_fingerprint_sha256(&fp_a);
    let sha_b = sqlite_fingerprint_sha256(&fp_b);
    let deltas = diff_sqlite_fingerprints(&fp_a, &fp_b);

    let ledger_mode = match &args.ledger_mode {
        Some(m) => parse_ledger_mode(m)?,
        None => SqliteLedgerMatchMode::Exact,
    };
    let ledger_violations = match (&doc_a.ledger, &doc_b.ledger) {
        (Some(la), Some(lb)) => compare_ledger(ledger_mode, la, lb),
        _ => Vec::new(),
    };

    let (evidence, evidence_present, citation_failures) = if let Some(port_src) = &args.port_source
    {
        let src_root = resolve_path(repo, port_src);
        let cit_report = verify_sqlite_contract_citations(&src_root, &doc_b)
            .map_err(|err| CliError::with_exit_code("citation_error", err.to_string(), 1))?;
        let ev = SqliteDocPortEvidence {
            required: cit_report.required,
            covered: cit_report.covered,
            stale: cit_report.stale,
        };
        (Some(ev), true, cit_report.failures)
    } else {
        // Without --port-source, derive coverage from whether each required element in doc_b
        // carries at least one citation.
        let required = doc_b.evidence_keys();
        let mut covered = Vec::new();
        for t in &doc_b.tables {
            if !t.citations.is_empty() {
                covered.push(format!("table:{}", t.name));
            }
            for c in &t.columns {
                if !c.citations.is_empty() {
                    covered.push(format!("column:{}.{}", t.name, c.name));
                }
            }
            for idx in &t.indexes {
                if !idx.citations.is_empty() {
                    covered.push(format!("index:{}.{}", t.name, idx.name));
                }
            }
            for fk in &t.foreign_keys {
                if !fk.citations.is_empty() {
                    covered.push(format!(
                        "fk:{}({}).{}",
                        t.name,
                        fk.from_cols.join(","),
                        fk.ref_table
                    ));
                }
            }
        }
        if doc_b
            .ledger
            .as_ref()
            .is_some_and(|l| !l.citations.is_empty())
        {
            covered.push("ledger".to_owned());
        }
        if doc_b
            .pragmas
            .as_ref()
            .is_some_and(|p| !p.citations.is_empty())
        {
            covered.push("pragmas".to_owned());
        }
        let present = !covered.is_empty() || required.is_empty();
        (
            present.then_some(SqliteDocPortEvidence {
                required,
                covered,
                stale: Vec::new(),
            }),
            present,
            Vec::new(),
        )
    };

    let flags = PortFlags {
        allow_added: args.allow_added,
        allow_missing: args.allow_missing,
        skip_evidence: args.skip_evidence,
        accept_skew: args.accept_fingerprint_skew,
    };

    let decision = sqlite_port_gate(flags, &fp_a, &fp_b, evidence.as_ref(), None);
    let uncovered_evidence = evidence
        .as_ref()
        .map_or_else(Vec::new, crate::core::sqlite_contract::sqlite_doc_uncovered);
    let stale_evidence = evidence
        .as_ref()
        .map_or_else(Vec::new, |ev| ev.stale.clone());

    Ok(SqlitePortGateReport {
        profile: "sqlite-port".to_owned(),
        passed: decision.passed,
        exit_code: decision.exit_code,
        failure_class: decision.failure_class,
        from_contract: doc_a.name,
        to_contract: doc_b.name,
        from_fingerprint_version: fp_a.version,
        to_fingerprint_version: fp_b.version,
        from_fingerprint_sha256: sha_a,
        to_fingerprint_sha256: sha_b,
        deltas,
        ledger_violations,
        evidence_present,
        uncovered_evidence,
        stale_evidence,
        citation_failures,
    })
}

fn merge_pragma_overrides(
    extracted: Option<SqlitePragmaDoc>,
    args: &RegisterSqliteArgs,
) -> Result<Option<SqlitePragmaDoc>, CliError> {
    let any_override = args.pragma_journal_mode.is_some()
        || args.pragma_synchronous.is_some()
        || args.pragma_foreign_keys.is_some()
        || args.pragma_busy_timeout_ms.is_some();
    if extracted.is_none() && !any_override {
        return Ok(None);
    }
    let mut doc = extracted.unwrap_or(SqlitePragmaDoc {
        journal_mode: SqliteJournalMode::Wal,
        synchronous: SqliteSynchronousMode::Full,
        foreign_keys_on: true,
        busy_timeout_min_ms: 0,
        citations: Vec::new(),
    });
    if let Some(jm) = &args.pragma_journal_mode {
        doc.journal_mode = SqliteJournalMode::parse(jm).ok_or_else(|| {
            CliError::with_exit_code("usage_error", format!("invalid journal_mode {jm:?}"), 2)
        })?;
    }
    if let Some(sync) = &args.pragma_synchronous {
        doc.synchronous = SqliteSynchronousMode::parse(sync).ok_or_else(|| {
            CliError::with_exit_code(
                "usage_error",
                format!("invalid synchronous mode {sync:?}"),
                2,
            )
        })?;
    }
    if let Some(fk) = args.pragma_foreign_keys {
        doc.foreign_keys_on = fk;
    }
    if let Some(ms) = args.pragma_busy_timeout_ms {
        doc.busy_timeout_min_ms = ms;
    }
    Ok(Some(doc))
}

fn parse_ledger_mode(raw: &str) -> Result<SqliteLedgerMatchMode, CliError> {
    SqliteLedgerMatchMode::parse(raw).ok_or_else(|| {
        CliError::with_exit_code(
            "usage_error",
            format!("invalid --ledger-mode {raw:?}: expected exact or prefix"),
            2,
        )
    })
}

fn load_contract_doc(path: &Path) -> Result<SqliteContractDoc, CliError> {
    let raw = fs::read_to_string(path).map_err(|err| {
        CliError::with_exit_code(
            "io_error",
            format!("failed to read SQLite contract {}: {err}", path.display()),
            1,
        )
    })?;
    let doc: SqliteContractDoc = serde_json::from_str(&raw).map_err(|err| {
        CliError::with_exit_code(
            "invalid_contract",
            format!("invalid SQLite contract JSON {}: {err}", path.display()),
            2,
        )
    })?;
    doc.validate()
        .map_err(|err| CliError::with_exit_code("invalid_contract", err, 2))?;
    Ok(doc)
}

fn probe_cli_error(err: SqliteProbeError) -> CliError {
    match err {
        SqliteProbeError::InvalidPlan(_) | SqliteProbeError::InvalidIdentifier(_) => {
            CliError::with_exit_code("invalid_sqlite_plan", err.to_string(), 2)
        }
        other => CliError::with_exit_code("sqlite_probe_error", other.to_string(), 1),
    }
}

fn resolve_path(repo: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo.join(path)
    }
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), CliError> {
    let mut rendered = serde_json::to_string_pretty(value)?;
    rendered.push('\n');
    write_text_file(path, &rendered)
}

fn write_text_file(path: &Path, content: &str) -> Result<(), CliError> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(dir) = parent {
        fs::create_dir_all(dir).map_err(|err| {
            CliError::new(
                "io_error",
                format!("failed to create directory {}: {err}", dir.display()),
            )
        })?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output");
    let tmp_name = format!(".tmp-{}-{file_name}", std::process::id());
    let tmp_path = match parent {
        Some(dir) => dir.join(tmp_name),
        None => PathBuf::from(tmp_name),
    };
    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp_path)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(CliError::new(
            "io_error",
            format!("failed to write {}: {err}", path.display()),
        ));
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CliError::new(
            "io_error",
            format!("failed to move {} into place: {err}", path.display()),
        ));
    }
    Ok(())
}
