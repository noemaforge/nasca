use super::*;
use crate::core::fingerprint::FingerprintDeltaClass;
use crate::core::fragment::Citation;
use crate::core::port_gate::{
    FingerprintSkew, PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING, PORT_EXIT_SKEW, PortFlags,
};

fn dummy_citation(file: &str, line: u32, snippet: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: line,
        end_line: line,
        snippet: snippet.to_owned(),
    }
}

#[test]
fn ddl_type_affinity_rules() {
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("INTEGER"),
        SqliteTypeAffinity::Integer
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("BIGINT"),
        SqliteTypeAffinity::Integer
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("UNSIGNED BIG INT"),
        SqliteTypeAffinity::Integer
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("VARCHAR(255)"),
        SqliteTypeAffinity::Text
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("CHARACTER(20)"),
        SqliteTypeAffinity::Text
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("CLOB"),
        SqliteTypeAffinity::Text
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("TEXT"),
        SqliteTypeAffinity::Text
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("BLOB"),
        SqliteTypeAffinity::Blob
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type(""),
        SqliteTypeAffinity::Blob
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("REAL"),
        SqliteTypeAffinity::Real
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("DOUBLE PRECISION"),
        SqliteTypeAffinity::Real
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("FLOAT"),
        SqliteTypeAffinity::Real
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("NUMERIC"),
        SqliteTypeAffinity::Numeric
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("DECIMAL(10,5)"),
        SqliteTypeAffinity::Numeric
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("BOOLEAN"),
        SqliteTypeAffinity::Numeric
    );
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("DATETIME"),
        SqliteTypeAffinity::Numeric
    );
    // SQLite rule: "FLOATING POINT" contains "INT" so it maps to INTEGER affinity.
    assert_eq!(
        SqliteTypeAffinity::from_declared_type("FLOATING POINT"),
        SqliteTypeAffinity::Integer
    );
}

#[test]
fn ddl_parser_extracts_tables_fks_indexes_alter_pragmas_utf8_and_comments() {
    let m1 = r#"-- Leading comment with café UTF-8
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;

/* Multi-line comment
   CREATE TABLE fake_ignored (id INT);
   with unicode ✓ */
CREATE TABLE IF NOT EXISTS main."jobs" (
    "id" TEXT PRIMARY KEY NOT NULL,
    [kind] VARCHAR(64) NOT NULL DEFAULT 'render''s job',
    `parent_id` TEXT REFERENCES "jobs"(id) ON DELETE SET NULL ON UPDATE CASCADE,
    payload BLOB,
    priority INTEGER DEFAULT 0
) WITHOUT ROWID, STRICT;

CREATE TABLE IF NOT EXISTS "runs" (
    id TEXT NOT NULL,
    job_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    score REAL,
    PRIMARY KEY (id, job_id),
    UNIQUE (id),
    FOREIGN KEY (job_id) REFERENCES "jobs"(id) ON DELETE CASCADE ON UPDATE NO ACTION
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_runs_active
    ON runs (job_id, status DESC)
    WHERE status = 'running';
"#;
    let m2 = r#"
ALTER TABLE "jobs" ADD COLUMN notes TEXT DEFAULT '';
ALTER TABLE runs ADD archived INTEGER NOT NULL DEFAULT 0;
"#;

    let ext = extract_ddl_from_files(&[
        ("migrations/001_init.sql".to_owned(), m1.to_owned()),
        ("migrations/002_alter.sql".to_owned(), m2.to_owned()),
    ]);
    assert!(ext.warnings.is_empty(), "warnings: {:?}", ext.warnings);
    assert_eq!(ext.tables.len(), 2);

    let pragmas = ext.pragmas.expect("pragmas parsed");
    assert_eq!(pragmas.journal_mode, SqliteJournalMode::Wal);
    assert_eq!(pragmas.synchronous, SqliteSynchronousMode::Full);
    assert!(pragmas.foreign_keys_on);
    assert_eq!(pragmas.busy_timeout_min_ms, 5000);
    assert_eq!(pragmas.citations.len(), 4);

    let jobs = &ext.tables[0];
    assert_eq!(jobs.name, "jobs");
    assert!(jobs.without_rowid);
    assert!(jobs.strict);
    assert_eq!(jobs.columns.len(), 6); // 5 + altered `notes`
    assert_eq!(jobs.columns[0].name, "id");
    assert!(jobs.columns[0].primary_key);
    assert!(!jobs.columns[0].nullable);
    assert_eq!(jobs.columns[1].name, "kind");
    assert_eq!(jobs.columns[1].type_affinity, SqliteTypeAffinity::Text);
    assert_eq!(
        jobs.columns[1].default_expr.as_deref(),
        Some("'render''s job'")
    );
    assert_eq!(jobs.columns[2].name, "parent_id");
    assert_eq!(jobs.columns[3].type_affinity, SqliteTypeAffinity::Blob);
    assert_eq!(jobs.columns[5].name, "notes");
    assert_eq!(jobs.foreign_keys.len(), 1);
    assert_eq!(jobs.foreign_keys[0].ref_table, "jobs");
    assert_eq!(jobs.foreign_keys[0].on_delete, SqliteFkAction::SetNull);
    assert_eq!(jobs.foreign_keys[0].on_update, SqliteFkAction::Cascade);

    let runs = &ext.tables[1];
    assert_eq!(runs.name, "runs");
    assert!(!runs.without_rowid);
    assert!(runs.strict);
    assert_eq!(runs.columns.len(), 5); // 4 + altered `archived`
    assert!(runs.columns[0].primary_key);
    assert!(runs.columns[0].unique);
    assert!(runs.columns[1].primary_key);
    assert_eq!(runs.columns[3].type_affinity, SqliteTypeAffinity::Real);
    assert_eq!(runs.columns[4].name, "archived");
    assert!(!runs.columns[4].nullable);
    assert_eq!(runs.foreign_keys.len(), 1);
    assert_eq!(runs.foreign_keys[0].on_delete, SqliteFkAction::Cascade);
    assert_eq!(runs.indexes.len(), 1);
    let idx = &runs.indexes[0];
    assert_eq!(idx.name, "idx_runs_active");
    assert!(idx.is_unique);
    assert!(idx.is_partial);
    assert_eq!(idx.cols, vec!["job_id", "status"]);
    assert_eq!(idx.where_clause.as_deref(), Some("status = 'running'"));

    assert_eq!(
        parse_table_options_from_create_sql("CREATE TABLE t (a INT) STRICT, WITHOUT ROWID"),
        (true, true)
    );
    assert_eq!(
        parse_index_partial_from_create_sql("CREATE INDEX i ON t (a) WHERE a IS NOT NULL;"),
        (true, Some("a IS NOT NULL".to_owned()))
    );
}

fn sample_doc(order_reversed: bool) -> SqliteContractDoc {
    let col_a = SqliteColumnDoc {
        name: "alpha".to_owned(),
        declared_type: Some(if order_reversed {
            "VARCHAR(32)".to_owned()
        } else {
            "TEXT".to_owned()
        }),
        type_affinity: SqliteTypeAffinity::Text,
        nullable: false,
        primary_key: true,
        unique: false,
        default_expr: None,
        citations: if order_reversed {
            vec![dummy_citation("b.sql", 2, "alpha TEXT")]
        } else {
            vec![dummy_citation("a.sql", 1, "alpha VARCHAR(32)")]
        },
    };
    let col_b = SqliteColumnDoc {
        name: "beta".to_owned(),
        declared_type: Some("INTEGER".to_owned()),
        type_affinity: SqliteTypeAffinity::Integer,
        nullable: true,
        primary_key: false,
        unique: false,
        default_expr: Some("0".to_owned()),
        citations: Vec::new(),
    };
    let t1 = SqliteTableDoc {
        name: "items".to_owned(),
        columns: if order_reversed {
            vec![col_b.clone(), col_a.clone()]
        } else {
            vec![col_a.clone(), col_b.clone()]
        },
        foreign_keys: Vec::new(),
        indexes: vec![SqliteIndexDoc {
            name: "idx_items_beta".to_owned(),
            table: "items".to_owned(),
            cols: vec!["beta".to_owned()],
            is_unique: false,
            is_partial: true,
            where_clause: Some("beta > 0".to_owned()),
            citations: Vec::new(),
        }],
        without_rowid: false,
        strict: true,
        citations: Vec::new(),
    };
    let t2 = SqliteTableDoc {
        name: "accounts".to_owned(),
        columns: vec![col_a],
        foreign_keys: Vec::new(),
        indexes: Vec::new(),
        without_rowid: true,
        strict: true,
        citations: Vec::new(),
    };
    SqliteContractDoc {
        version: SQLITE_CONTRACT_VERSION.to_owned(),
        fingerprint_version: SQLITE_FINGERPRINT_VERSION,
        name: "keel-store".to_owned(),
        tables: if order_reversed {
            vec![t2, t1]
        } else {
            vec![t1, t2]
        },
        ledger: Some(SqliteMigrationLedgerDoc {
            table_name: "keel_schema_migrations".to_owned(),
            version_col: "version".to_owned(),
            applied_at_col: Some("applied_at".to_owned()),
            versions: vec!["001".to_owned(), "002".to_owned()],
            citations: Vec::new(),
        }),
        pragmas: Some(SqlitePragmaDoc {
            journal_mode: SqliteJournalMode::Wal,
            synchronous: SqliteSynchronousMode::Full,
            foreign_keys_on: true,
            busy_timeout_min_ms: 5000,
            citations: Vec::new(),
        }),
    }
}

#[test]
fn fingerprint_is_permutation_and_citation_invariant() {
    let fp1 = sqlite_contract_fingerprint(&sample_doc(false));
    let fp2 = sqlite_contract_fingerprint(&sample_doc(true));
    assert_eq!(fp1, fp2);
    assert_eq!(
        sqlite_fingerprint_sha256(&fp1),
        sqlite_fingerprint_sha256(&fp2)
    );
    assert!(diff_sqlite_fingerprints(&fp1, &fp2).is_empty());
}

#[test]
fn pragma_monotonicity_and_violations() {
    let req = SqlitePragmaDoc {
        journal_mode: SqliteJournalMode::Wal,
        synchronous: SqliteSynchronousMode::Full,
        foreign_keys_on: true,
        busy_timeout_min_ms: 5000,
        citations: Vec::new(),
    };
    // EXTRA >= FULL and 10000 >= 5000 -> passes.
    let ok = SqliteObservedPragmas {
        journal_mode: SqliteJournalMode::Wal,
        synchronous: SqliteSynchronousMode::Extra,
        foreign_keys_on: true,
        busy_timeout_ms: 10000,
    };
    assert!(validate_pragmas(&req, &ok).is_empty());

    // Violations on every field.
    let bad = SqliteObservedPragmas {
        journal_mode: SqliteJournalMode::Delete,
        synchronous: SqliteSynchronousMode::Normal,
        foreign_keys_on: false,
        busy_timeout_ms: 100,
    };
    assert_eq!(
        validate_pragmas(&req, &bad),
        vec![
            SqlitePragmaViolationKind::JournalModeMismatch,
            SqlitePragmaViolationKind::SynchronousTooLow,
            SqlitePragmaViolationKind::ForeignKeysDisabled,
            SqlitePragmaViolationKind::BusyTimeoutTooLow,
        ]
    );
}

#[test]
fn ledger_exact_vs_prefix_matching() {
    let expected = SqliteMigrationLedgerDoc {
        table_name: "keel_schema_migrations".to_owned(),
        version_col: "version".to_owned(),
        applied_at_col: Some("applied_at".to_owned()),
        versions: vec!["001".to_owned(), "002".to_owned()],
        citations: Vec::new(),
    };
    let mut extended = expected.clone();
    extended.versions.push("003".to_owned());

    assert_eq!(
        compare_ledger(SqliteLedgerMatchMode::Exact, &expected, &extended),
        vec![SqliteLedgerViolationKind::VersionHistoryMismatch]
    );
    assert!(compare_ledger(SqliteLedgerMatchMode::PrefixMatch, &expected, &extended).is_empty());
    assert_eq!(
        compare_ledger(SqliteLedgerMatchMode::PrefixMatch, &extended, &expected),
        vec![SqliteLedgerViolationKind::VersionHistoryMismatch]
    );
}

#[test]
fn port_gate_enforces_precedence_skew_evidence_drift() {
    let from = sqlite_contract_fingerprint(&sample_doc(false));
    let mut to_skew = from.clone();
    to_skew.version = 2;
    let mut to_drift = from.clone();
    to_drift.tables[0].columns[0].nullable = true;

    let full_ev = SqliteDocPortEvidence {
        required: vec!["table:items".to_owned()],
        covered: vec!["table:items".to_owned()],
        stale: Vec::new(),
    };
    let stale_ev = SqliteDocPortEvidence {
        required: vec!["table:items".to_owned()],
        covered: vec!["table:items".to_owned()],
        stale: vec!["table:items".to_owned()],
    };

    // Pass.
    let d = sqlite_port_gate(PortFlags::default(), &from, &from, Some(&full_ev), None);
    assert_eq!(d.exit_code, 0);

    // Drift -> 3.
    let d = sqlite_port_gate(PortFlags::default(), &from, &to_drift, Some(&full_ev), None);
    assert_eq!(d.exit_code, PORT_EXIT_DRIFT);
    assert!(
        diff_sqlite_fingerprints(&from, &to_drift)
            .iter()
            .any(|delta| delta.class == FingerprintDeltaClass::Changed)
    );

    // Missing/stale evidence beats drift -> 4.
    let d = sqlite_port_gate(
        PortFlags::default(),
        &from,
        &to_drift,
        Some(&stale_ev),
        None,
    );
    assert_eq!(d.exit_code, PORT_EXIT_EVIDENCE_MISSING);

    // Skew beats evidence and drift -> 5.
    let d = sqlite_port_gate(PortFlags::default(), &from, &to_skew, None, None);
    assert_eq!(d.exit_code, PORT_EXIT_SKEW);

    // Accepted skew falls through to evidence -> 4, then pass with skip_evidence.
    let skew_flags = PortFlags {
        accept_skew: Some(FingerprintSkew { from: 1, to: 2 }),
        ..PortFlags::default()
    };
    let d = sqlite_port_gate(skew_flags, &from, &to_skew, None, None);
    assert_eq!(d.exit_code, PORT_EXIT_EVIDENCE_MISSING);

    let d = sqlite_port_gate(skew_flags, &from, &to_skew, Some(&full_ev), None);
    assert_eq!(d.exit_code, 0);

    // Runtime FK check failure triggers drift (3).
    let rt_fk_fail = SqliteDocRuntimeCheck {
        observed_pragmas: Some(SqliteObservedPragmas {
            journal_mode: SqliteJournalMode::Wal,
            synchronous: SqliteSynchronousMode::Full,
            foreign_keys_on: true,
            busy_timeout_ms: 5000,
        }),
        observed_ledger: sample_doc(false).ledger,
        ledger_mode: SqliteLedgerMatchMode::Exact,
        integrity_ok: true,
        foreign_key_check_ok: false,
    };
    let d = sqlite_port_gate(
        PortFlags::default(),
        &from,
        &from,
        Some(&full_ev),
        Some(&rt_fk_fail),
    );
    assert_eq!(d.exit_code, PORT_EXIT_DRIFT);
}

#[test]
fn brief_manifest_is_deterministic() {
    let m1 = build_sqlite_briefs(&sample_doc(false));
    let m2 = build_sqlite_briefs(&sample_doc(true));
    assert_eq!(m1.fingerprint_sha256, m2.fingerprint_sha256);
    assert_eq!(m1.tables.len(), 2);
    assert_eq!(m1.tables[0].name, "accounts");
    assert_eq!(m1.tables[1].name, "items");
    let md = render_sqlite_store_markdown(&m1);
    assert!(md.contains("keel_schema_migrations"));
    assert!(md.contains("journal_mode = wal"));
}
