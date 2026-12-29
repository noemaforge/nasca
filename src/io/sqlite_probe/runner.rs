//! Differential SQLite database comparison and cross-runtime argv probe
//! runner (issue #221).

use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::core::port_gate::{
    PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING, PortFailureClass, PortFlags, decide_gate,
};
use crate::core::sqlite_contract::{
    SQLITE_FINGERPRINT_VERSION, SqliteContractDoc, SqliteDelta, SqliteDocPortEvidence,
    SqliteDocRuntimeCheck, SqliteLedgerMatchMode, SqliteLedgerViolationKind,
    SqlitePragmaViolationKind, compare_ledger, diff_sqlite_fingerprints,
    sqlite_contract_fingerprint, sqlite_fingerprint_sha256, sqlite_port_gate, validate_pragmas,
};

use super::inspect::{SqliteInspection, SqliteLedgerConfig, inspect_database, query_rows};
use super::plan::{SqliteRuntimeCommand, load_sqlite_probe_plan};

/// Explains the distinction between DB-header persisted PRAGMAs and
/// connection-scoped PRAGMAs in SQLite.
pub const CONNECTION_SCOPED_PRAGMA_NOTE: &str = "journal_mode is persisted in the SQLite file header; \
synchronous, foreign_keys, and busy_timeout are connection-scoped in SQLite and reflect the \
inspection connection defaults unless enforced via --strict-connection-pragmas or runtime self-report.";

/// Maximum time to wait draining child stdout/stderr pipes after `kill()`.
const POST_KILL_DRAIN_MS: u64 = 250;

static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Error produced by SQLite introspection, plan loading, or runtime execution.
#[derive(Debug)]
pub enum SqliteProbeError {
    MissingDatabase(PathBuf),
    InvalidIdentifier(String),
    InvalidPlan(String),
    Sqlite {
        path: PathBuf,
        message: String,
    },
    Io {
        path: PathBuf,
        message: String,
    },
    RuntimeFailed {
        role: String,
        status: Option<i32>,
        stderr: String,
    },
    RuntimeTimeout {
        role: String,
        timeout_secs: u64,
    },
}

impl fmt::Display for SqliteProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingDatabase(p) => write!(f, "SQLite database not found: {}", p.display()),
            Self::InvalidIdentifier(id) => write!(f, "unsafe SQLite identifier: {id:?}"),
            Self::InvalidPlan(msg) => write!(f, "invalid SQLite probe plan: {msg}"),
            Self::Sqlite { path, message } => {
                write!(f, "SQLite error on {}: {message}", path.display())
            }
            Self::Io { path, message } => write!(f, "I/O error on {}: {message}", path.display()),
            Self::RuntimeFailed {
                role,
                status,
                stderr,
            } => write!(
                f,
                "runtime {role} failed (exit {status:?}): {}",
                stderr.trim()
            ),
            Self::RuntimeTimeout { role, timeout_secs } => {
                write!(f, "runtime {role} timed out after {timeout_secs}s")
            }
        }
    }
}

impl std::error::Error for SqliteProbeError {}

/// Options controlling direct two-DB comparison.
#[derive(Debug, Clone, Default)]
pub struct SqliteCompareOptions {
    pub contract: Option<SqliteContractDoc>,
    pub evidence: Option<SqliteDocPortEvidence>,
    pub flags: PortFlags,
    pub ledger_cfg: SqliteLedgerConfig,
    pub ledger_mode: SqliteLedgerMatchMode,
    pub strict_connection_pragmas: bool,
    pub queries: Vec<(String, String, bool)>,
}

/// Result of one SQL row comparison query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SqliteQueryResult {
    pub name: String,
    pub sql: String,
    pub matched: bool,
    pub row_count_a: usize,
    pub row_count_b: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Captured outcome of one cross-runtime write/read leg.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SqliteCrossRuntimeLeg {
    pub writer: String,
    pub reader: String,
    pub writer_stdout: String,
    pub writer_stderr: String,
    pub reader_stdout: String,
    pub reader_stderr: String,
    pub integrity_ok: bool,
    pub foreign_keys_ok: bool,
    pub queries: Vec<SqliteQueryResult>,
    pub passed: bool,
}

/// Complete differential report for direct DB or cross-runtime plan comparisons.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SqliteCompareReport {
    pub mode: String,
    pub passed: bool,
    pub exit_code: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_class: Option<PortFailureClass>,
    pub from_fingerprint_sha256: String,
    pub to_fingerprint_sha256: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deltas: Vec<SqliteDelta>,
    pub integrity_a_ok: bool,
    pub integrity_b_ok: bool,
    pub foreign_keys_a_ok: bool,
    pub foreign_keys_b_ok: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pragma_violations_a: Vec<SqlitePragmaViolationKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pragma_violations_b: Vec<SqlitePragmaViolationKind>,
    pub pragma_note: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ledger_violations: Vec<SqliteLedgerViolationKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queries: Vec<SqliteQueryResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward_leg: Option<SqliteCrossRuntimeLeg>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_leg: Option<SqliteCrossRuntimeLeg>,
}

impl SqliteCompareReport {
    /// Render a concise human-readable summary.
    #[must_use]
    pub fn render_human(&self) -> String {
        let status = if self.passed { "PASS" } else { "FAIL" };
        let mut out = format!(
            "SQLite compare ({}): {status} (exit {})\n\
             from sha256: {}\n\
             to   sha256: {}\n\
             integrity: A={} B={}, foreign_keys: A={} B={}\n",
            self.mode,
            self.exit_code,
            self.from_fingerprint_sha256,
            self.to_fingerprint_sha256,
            if self.integrity_a_ok { "ok" } else { "FAIL" },
            if self.integrity_b_ok { "ok" } else { "FAIL" },
            if self.foreign_keys_a_ok { "ok" } else { "FAIL" },
            if self.foreign_keys_b_ok { "ok" } else { "FAIL" },
        );
        if let Some(fc) = self.failure_class {
            out.push_str(&format!("failure_class: {fc:?}\n"));
        }
        if !self.deltas.is_empty() {
            out.push_str(&format!("schema deltas: {}\n", self.deltas.len()));
            for d in &self.deltas {
                out.push_str(&format!("  - {:?}: {:?}\n", d.class, d.target));
            }
        }
        for v in &self.pragma_violations_a {
            out.push_str(&format!("  - pragma violation (A): {v:?}\n"));
        }
        for v in &self.pragma_violations_b {
            out.push_str(&format!("  - pragma violation (B): {v:?}\n"));
        }
        for v in &self.ledger_violations {
            out.push_str(&format!("  - ledger violation: {v:?}\n"));
        }
        for q in &self.queries {
            let tag = if q.matched { "PASS" } else { "FAIL" };
            out.push_str(&format!(
                "  [{tag}] query {} (rows A={}, B={})\n",
                q.name, q.row_count_a, q.row_count_b
            ));
        }
        out.push_str(&format!("note: {}\n", self.pragma_note));
        out
    }
}

/// Compare two existing SQLite database files directly, optionally against a
/// registered [`SqliteContractDoc`].
pub fn compare_databases(
    original_db: &Path,
    ported_db: &Path,
    options: &SqliteCompareOptions,
) -> Result<SqliteCompareReport, SqliteProbeError> {
    let insp_a = inspect_database(original_db, &options.ledger_cfg)?;
    let insp_b = inspect_database(ported_db, &options.ledger_cfg)?;

    let (fp_version, required_pragmas) = match &options.contract {
        Some(c) => (c.fingerprint_version, c.pragmas.as_ref()),
        None => (SQLITE_FINGERPRINT_VERSION, None),
    };

    let doc_a = insp_a.to_contract_doc("original", fp_version, required_pragmas);
    let doc_b = insp_b.to_contract_doc("ported", fp_version, required_pragmas);
    let fp_a = sqlite_contract_fingerprint(&doc_a);
    let fp_b = sqlite_contract_fingerprint(&doc_b);
    let sha_a = sqlite_fingerprint_sha256(&fp_a);
    let sha_b = sqlite_fingerprint_sha256(&fp_b);
    let deltas = diff_sqlite_fingerprints(&fp_a, &fp_b);

    let pragma_violations_a =
        check_pragmas(&insp_a, required_pragmas, options.strict_connection_pragmas);
    let pragma_violations_b =
        check_pragmas(&insp_b, required_pragmas, options.strict_connection_pragmas);

    let ledger_violations = match (&options.contract, &insp_a.ledger, &insp_b.ledger) {
        (Some(c), la, lb) if c.ledger.is_some() => {
            let exp = c.ledger.as_ref().expect("checked is_some");
            let mut v = Vec::new();
            match la {
                Some(a) => v.extend(compare_ledger(options.ledger_mode, exp, a)),
                None => v.push(SqliteLedgerViolationKind::TableNameMismatch),
            }
            match lb {
                Some(b) => v.extend(compare_ledger(options.ledger_mode, exp, b)),
                None => v.push(SqliteLedgerViolationKind::TableNameMismatch),
            }
            v
        }
        (_, Some(la), Some(lb)) => compare_ledger(options.ledger_mode, la, lb),
        (_, Some(_), None) | (_, None, Some(_)) => {
            vec![SqliteLedgerViolationKind::TableNameMismatch]
        }
        (_, None, None) => Vec::new(),
    };

    // When a contract is provided, verify BOTH insp_a and insp_b against the
    // contract tables as well as diffing A vs B directly.
    let mut all_deltas = deltas.clone();
    if let Some(c) = &options.contract {
        let mut c_fp = sqlite_contract_fingerprint(c);
        c_fp.pragmas = None;
        let mut a_no_p = fp_a.clone();
        a_no_p.pragmas = None;
        let mut b_no_p = fp_b.clone();
        b_no_p.pragmas = None;
        if options.ledger_mode == SqliteLedgerMatchMode::PrefixMatch && ledger_violations.is_empty()
        {
            c_fp.ledger = None;
            a_no_p.ledger = None;
            b_no_p.ledger = None;
        }
        all_deltas.extend(diff_sqlite_fingerprints(&c_fp, &a_no_p));
        all_deltas.extend(diff_sqlite_fingerprints(&c_fp, &b_no_p));
    }

    let mut query_results = Vec::new();
    let mut queries_ok = true;
    for (name, sql, expect_match) in &options.queries {
        let rows_a = query_rows(original_db, sql)?;
        let rows_b = query_rows(ported_db, sql)?;
        let matched = if *expect_match {
            rows_a.columns == rows_b.columns && rows_a.rows == rows_b.rows
        } else {
            true
        };
        if !matched {
            queries_ok = false;
        }
        query_results.push(SqliteQueryResult {
            name: name.clone(),
            sql: sql.clone(),
            matched,
            row_count_a: rows_a.rows.len(),
            row_count_b: rows_b.rows.len(),
            detail: (!matched).then(|| "query rows or columns differed between A and B".to_owned()),
        });
    }

    // Evaluate formal port gate over fingerprints + runtime check.
    // When `strict_connection_pragmas` is false, omit `pragmas` from the
    // model gate input so connection-scoped defaults (`foreign_keys`,
    // `synchronous`, `busy_timeout`) do not false-fail; DB-header
    // `journal_mode` is always verified via `check_pragmas` below.
    let mut gate_fp_a = fp_a.clone();
    let mut gate_fp_b = fp_b.clone();
    if !options.strict_connection_pragmas {
        gate_fp_a.pragmas = None;
        gate_fp_b.pragmas = None;
    }
    let runtime_check = SqliteDocRuntimeCheck {
        observed_pragmas: if options.strict_connection_pragmas {
            Some(insp_b.observed_pragmas.clone())
        } else {
            None
        },
        observed_ledger: insp_b.ledger.clone(),
        ledger_mode: options.ledger_mode,
        integrity_ok: insp_a.integrity_ok && insp_b.integrity_ok,
        foreign_key_check_ok: insp_a.foreign_key_check_ok && insp_b.foreign_key_check_ok,
    };
    let effective_evidence = options.evidence.clone().unwrap_or_else(|| {
        // When no contract evidence sidecar is supplied for direct two-DB
        // comparison, treat DB introspection itself as covered evidence.
        SqliteDocPortEvidence {
            required: vec!["sqlite_probe".to_owned()],
            covered: vec!["sqlite_probe".to_owned()],
            stale: Vec::new(),
        }
    });
    let mut decision = sqlite_port_gate(
        options.flags,
        &gate_fp_a,
        &gate_fp_b,
        Some(&effective_evidence),
        Some(&runtime_check),
    );
    let extra_drift = !all_deltas.is_empty()
        || !pragma_violations_a.is_empty()
        || !pragma_violations_b.is_empty()
        || !ledger_violations.is_empty()
        || !queries_ok
        || !insp_a.integrity_ok
        || !insp_b.integrity_ok
        || !insp_a.foreign_key_check_ok
        || !insp_b.foreign_key_check_ok;
    if extra_drift && decision.exit_code == 0 {
        decision = decide_gate(false, false, true);
    }

    Ok(SqliteCompareReport {
        mode: "direct_db".to_owned(),
        passed: decision.passed,
        exit_code: decision.exit_code,
        failure_class: decision.failure_class,
        from_fingerprint_sha256: sha_a,
        to_fingerprint_sha256: sha_b,
        deltas: all_deltas,
        integrity_a_ok: insp_a.integrity_ok,
        integrity_b_ok: insp_b.integrity_ok,
        foreign_keys_a_ok: insp_a.foreign_key_check_ok,
        foreign_keys_b_ok: insp_b.foreign_key_check_ok,
        pragma_violations_a,
        pragma_violations_b,
        pragma_note: CONNECTION_SCOPED_PRAGMA_NOTE.to_owned(),
        ledger_violations,
        queries: query_results,
        forward_leg: None,
        reverse_leg: None,
    })
}

/// Execute a declarative TOML [`SqliteProbePlan`] in an isolated temp dir
/// under `TMPDIR` (falling back to `std::env::temp_dir()`).
pub fn run_sqlite_probe_plan(
    plan_path: &Path,
    base_dir: &Path,
    options: &SqliteCompareOptions,
) -> Result<SqliteCompareReport, SqliteProbeError> {
    let plan = load_sqlite_probe_plan(plan_path)?;
    let contract = if let Some(c) = &options.contract {
        Some(c.clone())
    } else if let Some(rel) = &plan.contract {
        let resolved = if rel.is_absolute() {
            rel.clone()
        } else {
            plan_path.parent().unwrap_or(base_dir).join(rel)
        };
        let raw = fs::read_to_string(&resolved).map_err(|err| SqliteProbeError::Io {
            path: resolved.clone(),
            message: err.to_string(),
        })?;
        let doc: SqliteContractDoc = serde_json::from_str(&raw).map_err(|err| {
            SqliteProbeError::InvalidPlan(format!(
                "invalid contract JSON {}: {err}",
                resolved.display()
            ))
        })?;
        Some(doc)
    } else {
        None
    };

    let ledger_cfg = SqliteLedgerConfig {
        table_name: plan
            .ledger_table
            .clone()
            .or_else(|| options.ledger_cfg.table_name.clone()),
        version_col: plan
            .ledger_version_col
            .clone()
            .or_else(|| options.ledger_cfg.version_col.clone()),
        applied_at_col: plan
            .ledger_applied_at_col
            .clone()
            .or_else(|| options.ledger_cfg.applied_at_col.clone()),
    };

    let temp_dir = IsolatedTempDir::create("nasca-sqlite-probe")?;
    let timeout = Duration::from_secs(plan.timeout_secs);
    let required_pragmas = contract.as_ref().and_then(|c| c.pragmas.as_ref());
    let fp_version = contract
        .as_ref()
        .map_or(SQLITE_FINGERPRINT_VERSION, |c| c.fingerprint_version);

    // Forward leg: runtime A writes DB, runtime B reads DB.
    let db_ab = temp_dir.path().join(format!("ab-{}", plan.db_name));
    let (mut forward_leg, insp_ab, rows_ab) = run_cross_runtime_leg(
        "runtime_a",
        &plan.runtime_a,
        "runtime_b",
        &plan.runtime_b,
        &db_ab,
        &plan.queries,
        &ledger_cfg,
        timeout,
        base_dir,
    )?;

    // Optional reverse leg: runtime B writes DB, runtime A reads DB.
    let (mut reverse_leg, insp_ba, rows_ba) = if plan.verify_reverse {
        let db_ba = temp_dir.path().join(format!("ba-{}", plan.db_name));
        let (leg, insp, rows) = run_cross_runtime_leg(
            "runtime_b",
            &plan.runtime_b,
            "runtime_a",
            &plan.runtime_a,
            &db_ba,
            &plan.queries,
            &ledger_cfg,
            timeout,
            base_dir,
        )?;
        (Some(leg), Some(insp), Some(rows))
    } else {
        (None, None, None)
    };

    // When both legs executed, compare actual query rows across A->B and B->A.
    if let (Some(rev), Some(ba_rows)) = (&mut reverse_leg, &rows_ba) {
        for (i, q) in plan.queries.iter().enumerate() {
            if !q.expect_rows_match {
                continue;
            }
            let a = &rows_ab[i];
            let b = &ba_rows[i];
            let matched = a.columns == b.columns && a.rows == b.rows;
            forward_leg.queries[i].row_count_b = b.rows.len();
            forward_leg.queries[i].matched &= matched;
            rev.queries[i].row_count_a = a.rows.len();
            rev.queries[i].matched &= matched;
            if !matched {
                let msg = "query rows or columns differed between A->B and B->A legs".to_owned();
                forward_leg.queries[i].detail = Some(msg.clone());
                rev.queries[i].detail = Some(msg);
                forward_leg.passed = false;
                rev.passed = false;
            }
        }
    }

    // Diff forward DB (insp_ab) against contract, reverse DB (insp_ba) against
    // contract, and insp_ab against insp_ba when verify_reverse is enabled.
    let fp_ab = sqlite_contract_fingerprint(&insp_ab.to_contract_doc(
        "runtime_a",
        fp_version,
        required_pragmas,
    ));
    let fp_ba = insp_ba.as_ref().map(|i| {
        sqlite_contract_fingerprint(&i.to_contract_doc("runtime_b", fp_version, required_pragmas))
    });
    let (fp_a, fp_b) = if let Some(c) = &contract {
        (
            sqlite_contract_fingerprint(c),
            fp_ba.clone().unwrap_or_else(|| fp_ab.clone()),
        )
    } else {
        (
            fp_ab.clone(),
            fp_ba.clone().unwrap_or_else(|| fp_ab.clone()),
        )
    };
    let mut ledger_violations = Vec::new();
    if let Some(c) = &contract
        && let Some(exp_l) = &c.ledger
    {
        match &insp_ab.ledger {
            Some(obs_l) => {
                ledger_violations.extend(compare_ledger(plan.ledger_mode, exp_l, obs_l));
            }
            None => ledger_violations.push(SqliteLedgerViolationKind::TableNameMismatch),
        }
        if let Some(ib) = &insp_ba {
            match &ib.ledger {
                Some(obs_l) => {
                    ledger_violations.extend(compare_ledger(plan.ledger_mode, exp_l, obs_l));
                }
                None => ledger_violations.push(SqliteLedgerViolationKind::TableNameMismatch),
            }
        }
    }
    if let (Some(la), Some(ib)) = (&insp_ab.ledger, &insp_ba) {
        match &ib.ledger {
            Some(lb) => ledger_violations.extend(compare_ledger(plan.ledger_mode, la, lb)),
            None => ledger_violations.push(SqliteLedgerViolationKind::TableNameMismatch),
        }
    }
    let mut deltas = Vec::new();
    if let Some(c) = &contract {
        let mut c_fp = sqlite_contract_fingerprint(c);
        c_fp.pragmas = None;
        let mut ab_cmp = fp_ab.clone();
        ab_cmp.pragmas = None;
        if plan.ledger_mode == SqliteLedgerMatchMode::PrefixMatch && ledger_violations.is_empty() {
            c_fp.ledger = None;
            ab_cmp.ledger = None;
        }
        deltas.extend(diff_sqlite_fingerprints(&c_fp, &ab_cmp));
        if let Some(ba) = &fp_ba {
            let mut ba_cmp = ba.clone();
            ba_cmp.pragmas = None;
            if plan.ledger_mode == SqliteLedgerMatchMode::PrefixMatch
                && ledger_violations.is_empty()
            {
                ba_cmp.ledger = None;
            }
            deltas.extend(diff_sqlite_fingerprints(&c_fp, &ba_cmp));
            deltas.extend(diff_sqlite_fingerprints(&ab_cmp, &ba_cmp));
        }
    } else if let Some(ba) = &fp_ba {
        deltas.extend(diff_sqlite_fingerprints(&fp_ab, ba));
    }
    let sha_a = sqlite_fingerprint_sha256(&fp_a);
    let sha_b = sqlite_fingerprint_sha256(&fp_b);

    let strict_pragmas = plan.strict_connection_pragmas || options.strict_connection_pragmas;
    let pragma_violations_a = check_pragmas(&insp_ab, required_pragmas, strict_pragmas);
    let pragma_violations_b = insp_ba.as_ref().map_or_else(Vec::new, |i| {
        check_pragmas(i, required_pragmas, strict_pragmas)
    });

    let integrity_b_ok = insp_ba.as_ref().is_none_or(|i| i.integrity_ok);
    let fk_b_ok = insp_ba.as_ref().is_none_or(|i| i.foreign_key_check_ok);

    let all_queries_ok = forward_leg.queries.iter().all(|q| q.matched)
        && reverse_leg
            .as_ref()
            .is_none_or(|l| l.queries.iter().all(|q| q.matched));

    let ev_missing = options
        .evidence
        .as_ref()
        .is_some_and(|e| !e.stale.is_empty() || e.required.iter().any(|r| !e.covered.contains(r)));
    let drift = !deltas.is_empty()
        || !pragma_violations_a.is_empty()
        || !pragma_violations_b.is_empty()
        || !ledger_violations.is_empty()
        || !insp_ab.integrity_ok
        || !integrity_b_ok
        || !insp_ab.foreign_key_check_ok
        || !fk_b_ok
        || !all_queries_ok
        || !forward_leg.passed
        || reverse_leg.as_ref().is_some_and(|l| !l.passed);

    let decision = decide_gate(false, ev_missing && !options.flags.skip_evidence, drift);
    let exit_code = match decision.failure_class {
        Some(PortFailureClass::MissingEvidence) => PORT_EXIT_EVIDENCE_MISSING,
        Some(PortFailureClass::StructuralDrift) => PORT_EXIT_DRIFT,
        _ => decision.exit_code,
    };

    Ok(SqliteCompareReport {
        mode: "cross_runtime_plan".to_owned(),
        passed: exit_code == 0,
        exit_code,
        failure_class: decision.failure_class,
        from_fingerprint_sha256: sha_a,
        to_fingerprint_sha256: sha_b,
        deltas,
        integrity_a_ok: insp_ab.integrity_ok,
        integrity_b_ok,
        foreign_keys_a_ok: insp_ab.foreign_key_check_ok,
        foreign_keys_b_ok: fk_b_ok,
        pragma_violations_a,
        pragma_violations_b,
        pragma_note: CONNECTION_SCOPED_PRAGMA_NOTE.to_owned(),
        ledger_violations,
        queries: forward_leg.queries.clone(),
        forward_leg: Some(forward_leg),
        reverse_leg,
    })
}

fn check_pragmas(
    insp: &SqliteInspection,
    required: Option<&crate::core::sqlite_contract::SqlitePragmaDoc>,
    strict_connection: bool,
) -> Vec<SqlitePragmaViolationKind> {
    let Some(req) = required else {
        return Vec::new();
    };
    let all = validate_pragmas(req, &insp.observed_pragmas);
    if strict_connection {
        all
    } else {
        // journal_mode is persisted in the DB file header and always verified.
        // synchronous, foreign_keys, and busy_timeout are connection-scoped.
        all.into_iter()
            .filter(|v| *v == SqlitePragmaViolationKind::JournalModeMismatch)
            .collect()
    }
}

#[allow(clippy::too_many_arguments)]
fn run_cross_runtime_leg(
    writer_name: &str,
    writer_cmd: &SqliteRuntimeCommand,
    reader_name: &str,
    reader_cmd: &SqliteRuntimeCommand,
    db_path: &Path,
    queries: &[super::plan::SqliteProbeQuery],
    ledger_cfg: &SqliteLedgerConfig,
    timeout: Duration,
    cwd: &Path,
) -> Result<
    (
        SqliteCrossRuntimeLeg,
        SqliteInspection,
        Vec<super::inspect::SqliteQueryRows>,
    ),
    SqliteProbeError,
> {
    let (writer_stdout, writer_stderr) =
        exec_runtime_command(writer_name, writer_cmd, "writer", db_path, timeout, cwd)?;
    let (reader_stdout, reader_stderr) =
        exec_runtime_command(reader_name, reader_cmd, "reader", db_path, timeout, cwd)?;

    let insp = inspect_database(db_path, ledger_cfg)?;
    let mut query_results = Vec::new();
    let mut raw_rows = Vec::with_capacity(queries.len());
    let queries_ok = true;
    for q in queries {
        let rows = query_rows(db_path, &q.sql)?;
        query_results.push(SqliteQueryResult {
            name: q.name.clone(),
            sql: q.sql.clone(),
            matched: true,
            row_count_a: rows.rows.len(),
            row_count_b: rows.rows.len(),
            detail: None,
        });
        raw_rows.push(rows);
    }

    let passed = insp.integrity_ok && insp.foreign_key_check_ok && queries_ok;
    Ok((
        SqliteCrossRuntimeLeg {
            writer: writer_name.to_owned(),
            reader: reader_name.to_owned(),
            writer_stdout,
            writer_stderr,
            reader_stdout,
            reader_stderr,
            integrity_ok: insp.integrity_ok,
            foreign_keys_ok: insp.foreign_key_check_ok,
            queries: query_results,
            passed,
        },
        insp,
        raw_rows,
    ))
}

fn exec_runtime_command(
    role_label: &str,
    cmd_spec: &SqliteRuntimeCommand,
    role: &str,
    db_path: &Path,
    timeout: Duration,
    cwd: &Path,
) -> Result<(String, String), SqliteProbeError> {
    let db_str = db_path.to_string_lossy();
    let program = cmd_spec.argv[0].replace("{db}", &db_str);
    let args: Vec<String> = cmd_spec.argv[1..]
        .iter()
        .map(|a| a.replace("{db}", &db_str))
        .collect();

    let mut cmd = Command::new(&program);
    cmd.args(&args)
        .current_dir(cwd)
        .env("NASCA_SQLITE_DB", db_path)
        .env("NASCA_SQLITE_ROLE", role)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in &cmd_spec.env {
        cmd.env(k, v.replace("{db}", &db_str));
    }

    let mut child = cmd.spawn().map_err(|err| SqliteProbeError::Io {
        path: PathBuf::from(&program),
        message: format!("failed to spawn {role_label}: {err}"),
    })?;

    let out_rx = child.stdout.take().map(spawn_pipe_reader);
    let err_rx = child.stderr.take().map(spawn_pipe_reader);

    let drain_timeout = Duration::from_millis(POST_KILL_DRAIN_MS);
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = collect_pipe(out_rx, true, drain_timeout);
                    let _ = collect_pipe(err_rx, true, drain_timeout);
                    return Err(SqliteProbeError::RuntimeTimeout {
                        role: role_label.to_owned(),
                        timeout_secs: timeout.as_secs(),
                    });
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = collect_pipe(out_rx, true, drain_timeout);
                let _ = collect_pipe(err_rx, true, drain_timeout);
                return Err(SqliteProbeError::Io {
                    path: PathBuf::from(&program),
                    message: format!("wait failed for {role_label}: {err}"),
                });
            }
        }
    };

    let stdout = collect_pipe(out_rx, false, drain_timeout);
    let stderr = collect_pipe(err_rx, false, drain_timeout);
    if !status.success() {
        return Err(SqliteProbeError::RuntimeFailed {
            role: role_label.to_owned(),
            status: status.code(),
            stderr,
        });
    }
    Ok((stdout, stderr))
}

fn spawn_pipe_reader<R: Read + Send + 'static>(mut reader: R) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = String::new();
        let _ = reader.read_to_string(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

fn collect_pipe(
    rx: Option<mpsc::Receiver<String>>,
    timed_out: bool,
    drain_timeout: Duration,
) -> String {
    let Some(rx) = rx else {
        return String::new();
    };
    if timed_out {
        rx.recv_timeout(drain_timeout).unwrap_or_default()
    } else {
        rx.recv().unwrap_or_default()
    }
}

struct IsolatedTempDir(PathBuf);

impl IsolatedTempDir {
    fn create(prefix: &str) -> Result<Self, SqliteProbeError> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..64 {
            let seq = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!("{prefix}-{pid}-{seq}"));
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(SqliteProbeError::Io {
                        path: dir,
                        message: err.to_string(),
                    });
                }
            }
        }
        Err(SqliteProbeError::Io {
            path: base,
            message: "failed to allocate exclusive temporary directory after 64 attempts"
                .to_owned(),
        })
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for IsolatedTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
