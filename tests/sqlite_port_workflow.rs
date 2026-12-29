//! End-to-end Keel-style SQLite contract workflow tests (issue #221).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use nasca::core::sqlite_contract::SqliteContractDoc;
use nasca::io::citation_reader::{SqliteAnchorTarget, verify_sqlite_citation};
use rusqlite::Connection;
use serde_json::Value;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("nasca-sqlite-wf-{label}-{pid}-{seq}"));
        fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn nasca_cmd() -> Command {
    Command::new(env!("CARGO_BIN_EXE_nasca"))
}

fn run_json(args: &[&str], repo: &Path) -> (i32, Value, String) {
    let output: Output = nasca_cmd()
        .arg("--json")
        .arg("--repo")
        .arg(repo)
        .args(args)
        .output()
        .expect("run nasca");
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let json = if stdout.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&stdout).unwrap_or_else(|e| {
            panic!("invalid stdout JSON ({e}) for args {args:?}:\nstdout={stdout}\nstderr={stderr}")
        })
    };
    (code, json, stderr)
}

const MIGRATION_001: &str = r#"-- Keel sqlitestore initial migration
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;

CREATE TABLE IF NOT EXISTS keel_schema_migrations (
    version TEXT PRIMARY KEY NOT NULL,
    applied_at TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS keel_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,
    priority INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID, STRICT;
"#;

const MIGRATION_002: &str = r#"-- Keel runs table and partial index
CREATE TABLE IF NOT EXISTS keel_runs (
    id TEXT PRIMARY KEY NOT NULL,
    job_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    FOREIGN KEY (job_id) REFERENCES keel_jobs(id) ON DELETE CASCADE
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_keel_runs_active
    ON keel_runs (job_id, status)
    WHERE status = 'running';
"#;

const MIGRATION_003: &str = r#"-- Add notes column
ALTER TABLE keel_runs ADD COLUMN notes TEXT DEFAULT '';
"#;

fn setup_keel_repo(root: &Path) {
    let mig_dir = root.join("migrations");
    fs::create_dir_all(&mig_dir).expect("create migrations dir");
    fs::write(mig_dir.join("001_init.sql"), MIGRATION_001).expect("write 001");
    fs::write(mig_dir.join("002_runs.sql"), MIGRATION_002).expect("write 002");
    fs::write(mig_dir.join("003_notes.sql"), MIGRATION_003).expect("write 003");
}

fn populate_keel_db(
    path: &Path,
    include_partial_index: bool,
    journal_wal: bool,
    versions: &[&str],
) {
    let conn = Connection::open(path).expect("open sqlite db");
    let jm = if journal_wal { "WAL" } else { "DELETE" };
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = {jm};\n\
         PRAGMA synchronous = FULL;\n\
         PRAGMA foreign_keys = ON;\n\
         PRAGMA busy_timeout = 5000;\n\
         CREATE TABLE keel_schema_migrations (version TEXT PRIMARY KEY NOT NULL, applied_at TEXT NOT NULL) STRICT;\n\
         CREATE TABLE keel_jobs (id TEXT PRIMARY KEY NOT NULL, kind TEXT NOT NULL, priority INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID, STRICT;\n\
         CREATE TABLE keel_runs (id TEXT PRIMARY KEY NOT NULL, job_id TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'pending', notes TEXT DEFAULT '', FOREIGN KEY (job_id) REFERENCES keel_jobs(id) ON DELETE CASCADE) STRICT;\n"
    ))
    .expect("init schema");
    if include_partial_index {
        conn.execute_batch(
            "CREATE UNIQUE INDEX idx_keel_runs_active ON keel_runs (job_id, status) WHERE status = 'running';",
        )
        .expect("create partial index");
    }
    for v in versions {
        conn.execute(
            "INSERT INTO keel_schema_migrations (version, applied_at) VALUES (?1, '2026-12-29T00:00:00Z')",
            [v],
        )
        .expect("insert ledger row");
    }
    conn.execute(
        "INSERT INTO keel_jobs (id, kind, priority) VALUES ('job-1', 'render', 10)",
        [],
    )
    .expect("insert job");
    conn.execute(
        "INSERT INTO keel_runs (id, job_id, status, notes) VALUES ('run-1', 'job-1', 'running', 'ok')",
        [],
    )
    .expect("insert run");
}

#[test]
fn register_brief_changes_and_anti_spoofing() {
    let scratch = ScratchDir::new("reg-changes");
    let repo = scratch.path();
    setup_keel_repo(repo);

    // 1. register-sqlite extracts schema + verifies citations -> exit 0.
    let contract_path = repo.join("sqlite-contract.json");
    let (code, reg_json, stderr) = run_json(
        &[
            "register-sqlite",
            "--name",
            "keel-sqlitestore",
            "--migration",
            "migrations/001_init.sql",
            "--migration",
            "migrations/002_runs.sql",
            "--migration",
            "migrations/003_notes.sql",
            "--ledger-table",
            "keel_schema_migrations",
            "--ledger-version",
            "001",
            "--ledger-version",
            "002",
            "--ledger-version",
            "003",
            "--out",
            "sqlite-contract.json",
        ],
        repo,
    );
    assert_eq!(code, 0, "stderr={stderr}, json={reg_json}");
    assert_eq!(reg_json["passed"], Value::Bool(true));
    assert_eq!(
        reg_json["citation_report"]["stale"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert!(contract_path.is_file());

    let doc: SqliteContractDoc =
        serde_json::from_str(&fs::read_to_string(&contract_path).unwrap()).unwrap();
    assert_eq!(doc.tables.len(), 3);
    let jobs = doc.tables.iter().find(|t| t.name == "keel_jobs").unwrap();
    assert!(jobs.strict);
    assert!(jobs.without_rowid);
    let runs = doc.tables.iter().find(|t| t.name == "keel_runs").unwrap();
    assert!(runs.columns.iter().any(|c| c.name == "notes"));
    assert_eq!(runs.indexes.len(), 1);
    assert!(runs.indexes[0].is_partial);

    // Anti-spoofing: a comment mentioning a fake table must NOT anchor.
    let spoof_path = repo.join("migrations/spoof.sql");
    fs::write(
        &spoof_path,
        "-- CREATE TABLE fake_spoof (id INT);\nSELECT 1;\n",
    )
    .unwrap();
    let spoof_check = verify_sqlite_citation(
        repo,
        &nasca::core::fragment::Citation {
            file: "migrations/spoof.sql".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "-- CREATE TABLE fake_spoof (id INT);".to_owned(),
        },
        &SqliteAnchorTarget::Table {
            name: "fake_spoof".to_owned(),
        },
    )
    .expect("verify spoof");
    assert!(!spoof_check.passed(), "comment must not anchor a table");

    // Anti-spoofing: Markdown prose backticks must NOT anchor a table.
    fs::write(repo.join("README.md"), "Table `keel_jobs` holds jobs.\n").unwrap();
    let md_spoof = verify_sqlite_citation(
        repo,
        &nasca::core::fragment::Citation {
            file: "README.md".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "Table `keel_jobs` holds jobs.".to_owned(),
        },
        &SqliteAnchorTarget::Table {
            name: "keel_jobs".to_owned(),
        },
    )
    .expect("verify markdown spoof");
    assert!(!md_spoof.passed(), "markdown prose must not anchor a table");

    // Path traversal on --migration must be rejected with exit 2.
    let (code, _, _) = run_json(
        &[
            "register-sqlite",
            "--name",
            "bad",
            "--migration",
            "../escape.sql",
        ],
        repo,
    );
    assert_eq!(code, 2, "traversal migration path must exit 2");

    // 2. port brief --profile sqlite writes deterministic manifest + markdown.
    let briefs_dir = repo.join("sqlite-briefs");
    let (code, brief_json, stderr) = run_json(
        &[
            "port",
            "brief",
            "--profile",
            "sqlite",
            "--contract",
            "sqlite-contract.json",
            "--out",
            "sqlite-briefs",
        ],
        repo,
    );
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(
        brief_json["manifest"]["tables"].as_array().unwrap().len(),
        3
    );
    assert!(briefs_dir.join("manifest.json").is_file());
    assert!(briefs_dir.join("README.md").is_file());
    assert!(briefs_dir.join("tables/keel-jobs.md").is_file());

    // 3. changes --profile sqlite-port: clean match -> 0.
    let (code, chg_json, stderr) = run_json(
        &[
            "changes",
            "--profile",
            "sqlite-port",
            "--contract-a",
            "sqlite-contract.json",
            "--contract-b",
            "sqlite-contract.json",
            "--port-source",
            ".",
        ],
        repo,
    );
    assert_eq!(code, 0, "stderr={stderr}, json={chg_json}");
    assert_eq!(chg_json["passed"], Value::Bool(true));

    // 4. Drift (missing index + altered nullability) -> exit 3.
    let mut drifted = doc.clone();
    let runs_mut = drifted
        .tables
        .iter_mut()
        .find(|t| t.name == "keel_runs")
        .unwrap();
    runs_mut.indexes.clear();
    runs_mut
        .columns
        .iter_mut()
        .find(|c| c.name == "job_id")
        .unwrap()
        .nullable = true;
    let drifted_path = repo.join("drifted.json");
    fs::write(
        &drifted_path,
        serde_json::to_string_pretty(&drifted).unwrap(),
    )
    .unwrap();
    let (code, drift_json, _) = run_json(
        &[
            "changes",
            "--profile",
            "sqlite-port",
            "--contract-a",
            "sqlite-contract.json",
            "--contract-b",
            "drifted.json",
            "--port-source",
            ".",
        ],
        repo,
    );
    assert_eq!(code, 3, "json={drift_json}");
    assert_eq!(drift_json["failure_class"], "structural_drift");

    // 5. Stale citation beats drift -> exit 4.
    let mut stale_doc = drifted.clone();
    stale_doc.tables[0].citations[0].snippet = "WRONG SNIPPET".to_owned();
    let stale_path = repo.join("stale.json");
    fs::write(
        &stale_path,
        serde_json::to_string_pretty(&stale_doc).unwrap(),
    )
    .unwrap();
    let (code, stale_json, _) = run_json(
        &[
            "changes",
            "--profile",
            "sqlite-port",
            "--contract-a",
            "sqlite-contract.json",
            "--contract-b",
            "stale.json",
            "--port-source",
            ".",
        ],
        repo,
    );
    assert_eq!(code, 4, "json={stale_json}");
    assert_eq!(stale_json["failure_class"], "missing_evidence");

    // 6. Skew beats evidence and drift -> exit 5.
    let mut skew_doc = stale_doc.clone();
    skew_doc.fingerprint_version = 2;
    let skew_path = repo.join("skew.json");
    fs::write(&skew_path, serde_json::to_string_pretty(&skew_doc).unwrap()).unwrap();
    let (code, skew_json, _) = run_json(
        &[
            "changes",
            "--profile",
            "sqlite-port",
            "--contract-a",
            "sqlite-contract.json",
            "--contract-b",
            "skew.json",
            "--port-source",
            ".",
        ],
        repo,
    );
    assert_eq!(code, 5, "json={skew_json}");
    assert_eq!(skew_json["failure_class"], "fingerprint_skew");
}

#[test]
fn compare_sqlite_direct_db_and_drift_detection() {
    let scratch = ScratchDir::new("direct-db");
    let root = scratch.path();
    setup_keel_repo(root);

    let (code, _, stderr) = run_json(
        &[
            "register-sqlite",
            "--name",
            "keel",
            "--migration",
            "migrations/001_init.sql",
            "--migration",
            "migrations/002_runs.sql",
            "--migration",
            "migrations/003_notes.sql",
            "--ledger-table",
            "keel_schema_migrations",
            "--ledger-version",
            "001",
            "--ledger-version",
            "002",
            "--ledger-version",
            "003",
            "--out",
            "contract.json",
        ],
        root,
    );
    assert_eq!(code, 0, "stderr={stderr}");

    let db_a = root.join("orig.db");
    let db_b = root.join("port.db");
    let db_drift = root.join("drift.db");
    let db_non_wal = root.join("nowal.db");
    populate_keel_db(&db_a, true, true, &["001", "002", "003"]);
    populate_keel_db(&db_b, true, true, &["001", "002", "003"]);
    populate_keel_db(&db_drift, false, true, &["001", "002"]);
    populate_keel_db(&db_non_wal, true, false, &["001", "002", "003"]);

    // Matching DBs -> exit 0.
    let (code, ok_json, stderr) = run_json(
        &[
            "port",
            "compare-sqlite",
            "--original-db",
            "orig.db",
            "--ported-db",
            "port.db",
            "--contract",
            "contract.json",
            "--query",
            "jobs=SELECT id, kind, priority FROM keel_jobs ORDER BY id",
            "--query",
            "runs=SELECT id, job_id, status, notes FROM keel_runs ORDER BY id",
        ],
        root,
    );
    assert_eq!(code, 0, "stderr={stderr}, json={ok_json}");
    assert_eq!(ok_json["integrity_a_ok"], Value::Bool(true));
    assert_eq!(ok_json["integrity_b_ok"], Value::Bool(true));
    assert_eq!(ok_json["foreign_keys_a_ok"], Value::Bool(true));
    assert_eq!(ok_json["foreign_keys_b_ok"], Value::Bool(true));

    // Missing partial index + mismatched ledger -> exit 3.
    let (code, drift_json, _) = run_json(
        &[
            "port",
            "compare-sqlite",
            "--original-db",
            "orig.db",
            "--ported-db",
            "drift.db",
            "--contract",
            "contract.json",
        ],
        root,
    );
    assert_eq!(code, 3, "json={drift_json}");
    assert!(!drift_json["deltas"].as_array().unwrap().is_empty());
    assert!(
        !drift_json["ledger_violations"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Wrong journal_mode (DELETE instead of required WAL) -> exit 3.
    let (code, jm_json, _) = run_json(
        &[
            "port",
            "compare-sqlite",
            "--original-db",
            "orig.db",
            "--ported-db",
            "nowal.db",
            "--contract",
            "contract.json",
        ],
        root,
    );
    assert_eq!(code, 3, "json={jm_json}");
    assert!(
        jm_json["pragma_violations_b"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "journal_mode_mismatch")
    );
}

#[test]
fn compare_sqlite_cross_runtime_plan_forward_and_reverse() {
    let scratch = ScratchDir::new("cross-rt");
    let root = scratch.path();
    setup_keel_repo(root);

    let (code, _, stderr) = run_json(
        &[
            "register-sqlite",
            "--name",
            "keel",
            "--migration",
            "migrations/001_init.sql",
            "--migration",
            "migrations/002_runs.sql",
            "--migration",
            "migrations/003_notes.sql",
            "--ledger-table",
            "keel_schema_migrations",
            "--ledger-version",
            "001",
            "--ledger-version",
            "002",
            "--ledger-version",
            "003",
            "--out",
            "contract.json",
        ],
        root,
    );
    assert_eq!(code, 0, "stderr={stderr}");

    // Two tiny Python3 runtimes simulating Go (A) and Blood/Rust (B).
    let py_script = r#"
import os, sqlite3, sys
db_path = sys.argv[1]
role = os.environ["NASCA_SQLITE_ROLE"]
runtime = sys.argv[2]
conn = sqlite3.connect(db_path)
conn.execute("PRAGMA journal_mode = WAL")
conn.execute("PRAGMA synchronous = FULL")
conn.execute("PRAGMA foreign_keys = ON")
conn.execute("PRAGMA busy_timeout = 5000")
if role == "writer":
    conn.executescript("""
        CREATE TABLE keel_schema_migrations (version TEXT PRIMARY KEY NOT NULL, applied_at TEXT NOT NULL) STRICT;
        CREATE TABLE keel_jobs (id TEXT PRIMARY KEY NOT NULL, kind TEXT NOT NULL, priority INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID, STRICT;
        CREATE TABLE keel_runs (id TEXT PRIMARY KEY NOT NULL, job_id TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'pending', notes TEXT DEFAULT '', FOREIGN KEY (job_id) REFERENCES keel_jobs(id) ON DELETE CASCADE) STRICT;
        CREATE UNIQUE INDEX idx_keel_runs_active ON keel_runs (job_id, status) WHERE status = 'running';
        INSERT INTO keel_schema_migrations VALUES ('001', '2026-12-29T00:00:00Z');
        INSERT INTO keel_schema_migrations VALUES ('002', '2026-12-29T00:00:00Z');
        INSERT INTO keel_schema_migrations VALUES ('003', '2026-12-29T00:00:00Z');
        INSERT INTO keel_jobs VALUES ('job-1', 'render', 7);
        INSERT INTO keel_runs VALUES ('run-1', 'job-1', 'running', 'hello');
    """)
    conn.commit()
    print(f"{runtime}:wrote")
else:
    rows = conn.execute("SELECT j.id, r.status, r.notes FROM keel_jobs j JOIN keel_runs r ON r.job_id = j.id").fetchall()
    assert rows == [("job-1", "running", "hello")], f"unexpected rows: {rows}"
    print(f"{runtime}:read:{len(rows)}")
conn.close()
"#;
    let script_path = root.join("rt.py");
    fs::write(&script_path, py_script).expect("write python runtime");

    let plan_toml = format!(
        r#"version = "1.0"
contract = "contract.json"
db_name = "keel.db"
ledger_table = "keel_schema_migrations"
ledger_mode = "exact"
verify_reverse = true
timeout_secs = 15

[runtime_a]
argv = ["python3", "{}", "{{db}}", "runtime-a"]

[runtime_b]
argv = ["python3", "{}", "{{db}}", "runtime-b"]

[[queries]]
name = "jobs_and_runs"
sql = "SELECT j.id, j.kind, r.status, r.notes FROM keel_jobs j JOIN keel_runs r ON r.job_id = j.id ORDER BY j.id"
expect_rows_match = true
"#,
        script_path.display(),
        script_path.display()
    );
    fs::write(root.join("plan.toml"), plan_toml).expect("write plan.toml");

    let (code, plan_json, stderr) =
        run_json(&["port", "compare-sqlite", "--plan", "plan.toml"], root);
    assert_eq!(code, 0, "stderr={stderr}, json={plan_json}");
    assert_eq!(plan_json["passed"], Value::Bool(true));
    assert_eq!(plan_json["integrity_a_ok"], Value::Bool(true));
    assert_eq!(plan_json["integrity_b_ok"], Value::Bool(true));
    assert_eq!(plan_json["foreign_keys_a_ok"], Value::Bool(true));
    assert_eq!(plan_json["foreign_keys_b_ok"], Value::Bool(true));
    assert!(plan_json["forward_leg"]["passed"].as_bool().unwrap());
    assert!(plan_json["reverse_leg"]["passed"].as_bool().unwrap());
}

#[test]
fn regression_audit_findings_1_through_7() {
    let scratch = ScratchDir::new("audit-reg");
    let root = scratch.path();
    setup_keel_repo(root);
    fs::create_dir_all(root.join("src")).unwrap();

    // Register baseline valid contract.
    let (code, _, stderr) = run_json(
        &[
            "register-sqlite",
            "--name",
            "keel",
            "--migration",
            "migrations/001_init.sql",
            "--migration",
            "migrations/002_runs.sql",
            "--migration",
            "migrations/003_notes.sql",
            "--ledger-table",
            "keel_schema_migrations",
            "--ledger-version",
            "001",
            "--ledger-version",
            "002",
            "--ledger-version",
            "003",
            "--out",
            "contract.json",
        ],
        root,
    );
    assert_eq!(code, 0, "stderr={stderr}");
    let base_doc: SqliteContractDoc =
        serde_json::from_str(&fs::read_to_string(root.join("contract.json")).unwrap()).unwrap();

    // Finding 1a: Go log string must NOT anchor table.
    fs::write(
        root.join("src/spoof.go"),
        "package s\nfunc f() { log.Println(\"remember to create keel_jobs someday\") }\n",
    )
    .unwrap();
    let res = verify_sqlite_citation(
        root,
        &nasca::core::fragment::Citation {
            file: "src/spoof.go".to_owned(),
            start_line: 2,
            end_line: 2,
            snippet: "func f() { log.Println(\"remember to create keel_jobs someday\") }"
                .to_owned(),
        },
        &SqliteAnchorTarget::Table {
            name: "keel_jobs".to_owned(),
        },
    )
    .unwrap();
    assert!(!res.passed(), "Go log string must not anchor table");

    // Finding 1b: Python `#` comment must NOT anchor table.
    fs::write(root.join("src/spoof.py"), "# \"keel_jobs\"\nx = 1\n").unwrap();
    let res = verify_sqlite_citation(
        root,
        &nasca::core::fragment::Citation {
            file: "src/spoof.py".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "# \"keel_jobs\"".to_owned(),
        },
        &SqliteAnchorTarget::Table {
            name: "keel_jobs".to_owned(),
        },
    )
    .unwrap();
    assert!(!res.passed(), "Python # comment must not anchor table");

    // Finding 1c: extensionless README and .mdx must NOT anchor.
    fs::write(root.join("README"), "\"keel_jobs\"\n").unwrap();
    let res = verify_sqlite_citation(
        root,
        &nasca::core::fragment::Citation {
            file: "README".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "\"keel_jobs\"".to_owned(),
        },
        &SqliteAnchorTarget::Table {
            name: "keel_jobs".to_owned(),
        },
    )
    .unwrap();
    assert!(!res.passed(), "extensionless README must not anchor table");

    // Finding 2: wrong PRAGMA value (`OFF` instead of `WAL`) and SELECT 'journal_mode' must fail.
    fs::write(
        root.join("migrations/bad_pragma.sql"),
        "PRAGMA journal_mode = OFF;\nSELECT 'journal_mode';\n",
    )
    .unwrap();
    let mut bad_pragma_doc = base_doc.clone();
    bad_pragma_doc.pragmas.as_mut().unwrap().citations = vec![nasca::core::fragment::Citation {
        file: "migrations/bad_pragma.sql".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "PRAGMA journal_mode = OFF;".to_owned(),
    }];
    let bad_pragma_path = root.join("bad-pragma.json");
    fs::write(
        &bad_pragma_path,
        serde_json::to_string_pretty(&bad_pragma_doc).unwrap(),
    )
    .unwrap();
    // Finding 3: register-sqlite --out must NOT write output when verification fails (exit 4).
    let should_not_exist = root.join("should-not-exist.json");
    let (code, reg_fail, _) = run_json(
        &[
            "register-sqlite",
            "--contract",
            "bad-pragma.json",
            "--out",
            "should-not-exist.json",
        ],
        root,
    );
    assert_eq!(code, 4, "json={reg_fail}");
    assert!(
        !should_not_exist.exists(),
        "--out must not be written when citation check fails"
    );

    // SQL string literal `SELECT 'journal_mode';` must not match PRAGMA anchor.
    let res = verify_sqlite_citation(
        root,
        &nasca::core::fragment::Citation {
            file: "migrations/bad_pragma.sql".to_owned(),
            start_line: 2,
            end_line: 2,
            snippet: "SELECT 'journal_mode';".to_owned(),
        },
        &SqliteAnchorTarget::Pragma {
            journal_mode: None,
            synchronous: None,
            foreign_keys_on: None,
            busy_timeout_min_ms: None,
        },
    )
    .unwrap();
    assert!(!res.passed(), "SQL string literal must not anchor PRAGMA");

    // Finding 4a: changes --profile sqlite-port without --port-source exits 4 (does not trust unverified citations).
    let (code, no_src_json, _) = run_json(
        &[
            "changes",
            "--profile",
            "sqlite-port",
            "--contract-a",
            "contract.json",
            "--contract-b",
            "contract.json",
        ],
        root,
    );
    assert_eq!(code, 4, "json={no_src_json}");
    assert_eq!(no_src_json["evidence_present"], Value::Bool(false));

    // Finding 4b: --ledger-mode prefix accepts extended history with --port-source.
    let mut extended_doc = base_doc.clone();
    extended_doc
        .ledger
        .as_mut()
        .unwrap()
        .versions
        .push("004".to_owned());
    fs::write(
        root.join("extended.json"),
        serde_json::to_string_pretty(&extended_doc).unwrap(),
    )
    .unwrap();
    let (code, pref_json, _) = run_json(
        &[
            "changes",
            "--profile",
            "sqlite-port",
            "--contract-a",
            "contract.json",
            "--contract-b",
            "extended.json",
            "--port-source",
            ".",
            "--ledger-mode",
            "prefix",
        ],
        root,
    );
    assert_eq!(code, 0, "json={pref_json}");

    // Finding 5: two EMPTY DBs compared against non-empty contract.json must FAIL (exit 3).
    let e1 = root.join("empty1.db");
    let e2 = root.join("empty2.db");
    Connection::open(&e1)
        .unwrap()
        .execute_batch("PRAGMA journal_mode=WAL;")
        .unwrap();
    Connection::open(&e2)
        .unwrap()
        .execute_batch("PRAGMA journal_mode=WAL;")
        .unwrap();
    let (code, empty_json, _) = run_json(
        &[
            "port",
            "compare-sqlite",
            "--original-db",
            "empty1.db",
            "--ported-db",
            "empty2.db",
            "--contract",
            "contract.json",
        ],
        root,
    );
    assert_eq!(
        code, 3,
        "empty DBs vs non-empty contract must fail: {empty_json}"
    );
    assert!(!empty_json["deltas"].as_array().unwrap().is_empty());

    // Finding 6: 0-row SELECT returning 0 rows on both DBs must PASS (exit 0).
    let full1 = root.join("full1.db");
    let full2 = root.join("full2.db");
    populate_keel_db(&full1, true, true, &["001", "002", "003"]);
    populate_keel_db(&full2, true, true, &["001", "002", "003"]);
    let (code, zero_json, stderr) = run_json(
        &[
            "port",
            "compare-sqlite",
            "--original-db",
            "full1.db",
            "--ported-db",
            "full2.db",
            "--contract",
            "contract.json",
            "--query",
            "none=SELECT id FROM keel_jobs WHERE id = 'missing'",
        ],
        root,
    );
    assert_eq!(code, 0, "stderr={stderr}, json={zero_json}");

    // Finding 7: ATTACH DATABASE and multi-statement queries must be rejected (exit 2).
    let (code, _, _) = run_json(
        &[
            "port",
            "compare-sqlite",
            "--original-db",
            "full1.db",
            "--ported-db",
            "full2.db",
            "--query",
            "evil=ATTACH DATABASE 'other.db' AS x",
        ],
        root,
    );
    assert_eq!(code, 2, "ATTACH DATABASE must be rejected");
    let (code, _, _) = run_json(
        &[
            "port",
            "compare-sqlite",
            "--original-db",
            "full1.db",
            "--ported-db",
            "full2.db",
            "--query",
            "multi=SELECT 1; SELECT 2",
        ],
        root,
    );
    assert_eq!(code, 2, "multi-statement query must be rejected");
}
