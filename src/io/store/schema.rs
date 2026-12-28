//! SQLite schema DDL, migrations, metadata/task queue methods, and read-only backup.

use super::*;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    repo_path TEXT PRIMARY KEY,
    git_commit TEXT NOT NULL,
    adapters_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    spec_title TEXT,
    spec_version TEXT,
    servers_json TEXT,
    emitted_outputs_json TEXT,
    examples_mode TEXT
);

CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('schema', 'route', 'requeue')),
    target_key TEXT NOT NULL,
    transport TEXT,
    discovery_source TEXT,
    status TEXT NOT NULL CHECK (status IN ('pending', 'claimed', 'done', 'excluded')),
    claim_id TEXT,
    claimed_at TEXT,
    lease_secs INTEGER NOT NULL DEFAULT 300,
    payload_json TEXT
);
CREATE INDEX IF NOT EXISTS idx_tasks_kind_status ON tasks (kind, status);
CREATE INDEX IF NOT EXISTS idx_tasks_status_claimed_at ON tasks (status, claimed_at);

CREATE TABLE IF NOT EXISTS verified_fragments (
    task_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    target_key TEXT NOT NULL,
    fragment_json TEXT NOT NULL,
    evidence_json TEXT NOT NULL,
    kept_element_count INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL,
    verified_commit TEXT NOT NULL DEFAULT '',
    nasca_version TEXT NOT NULL DEFAULT '',
    verified_at TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS drops (
    id INTEGER PRIMARY KEY,
    task_id TEXT NOT NULL,
    element_kind TEXT NOT NULL,
    pointer TEXT NOT NULL,
    drop_reason TEXT NOT NULL,
    citation_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_drops_task_id ON drops (task_id);

CREATE TRIGGER IF NOT EXISTS drops_no_update
BEFORE UPDATE ON drops
BEGIN
    SELECT RAISE(ABORT, 'drops table is append-only');
END;

CREATE TRIGGER IF NOT EXISTS drops_no_delete
BEFORE DELETE ON drops
BEGIN
    SELECT RAISE(ABORT, 'drops table is append-only');
END;

CREATE TABLE IF NOT EXISTS probe_runs (
    id INTEGER PRIMARY KEY,
    base_url TEXT NOT NULL,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    summary_json TEXT
);

CREATE TABLE IF NOT EXISTS captured_examples (
    pointer TEXT NOT NULL,
    step TEXT NOT NULL,
    run INTEGER NOT NULL,
    captured_at TEXT NOT NULL,
    body_json TEXT NOT NULL,
    PRIMARY KEY (pointer, step)
);
"#;

impl Store {
    pub(super) fn init_schema(conn: &mut Connection) -> StoreResult<()> {
        let version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(StoreError::UnsupportedSchemaVersion {
                found: version,
                supported: SCHEMA_VERSION,
            });
        }

        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(SCHEMA_SQL)?;
        // Version 1 -> 2 migration: track kept elements per fragment row.
        if !column_exists(&tx, "verified_fragments", "kept_element_count")? {
            tx.execute_batch(
                "ALTER TABLE verified_fragments
                 ADD COLUMN kept_element_count INTEGER NOT NULL DEFAULT 1;",
            )?;
        }
        // Version 2 -> 3 migration: verification provenance per fragment row.
        // Existing rows are preserved; unknown provenance stays empty and the
        // verification timestamp backfills from `updated_at`.
        if !column_exists(&tx, "verified_fragments", "verified_commit")? {
            tx.execute_batch(
                "ALTER TABLE verified_fragments
                 ADD COLUMN verified_commit TEXT NOT NULL DEFAULT '';",
            )?;
        }
        if !column_exists(&tx, "verified_fragments", "nasca_version")? {
            tx.execute_batch(
                "ALTER TABLE verified_fragments
                 ADD COLUMN nasca_version TEXT NOT NULL DEFAULT '';",
            )?;
        }
        if !column_exists(&tx, "verified_fragments", "verified_at")? {
            tx.execute_batch(
                "ALTER TABLE verified_fragments
                 ADD COLUMN verified_at TEXT NOT NULL DEFAULT '';",
            )?;
        }
        tx.execute(
            "UPDATE verified_fragments
             SET verified_at = updated_at
             WHERE verified_at = ''",
            [],
        )?;
        // Version 3 -> 4 migration: persisted assembly metadata and emitted
        // output fingerprints on the workspace metadata row. Existing rows
        // keep NULL (no override, no recorded outputs).
        for column in [
            "spec_title",
            "spec_version",
            "servers_json",
            "emitted_outputs_json",
        ] {
            if !column_exists(&tx, "meta", column)? {
                tx.execute_batch(&format!("ALTER TABLE meta ADD COLUMN {column} TEXT;"))?;
            }
        }
        // Version 4 -> 5 migration: per-task lease TTL. Existing rows keep
        // their status/lease fields and default to the five-minute lease.
        if !column_exists(&tx, "tasks", "lease_secs")? {
            tx.execute_batch(&format!(
                "ALTER TABLE tasks
                 ADD COLUMN lease_secs INTEGER NOT NULL DEFAULT {DEFAULT_LEASE_TTL_SECS};"
            ))?;
        }
        // Version 5 -> 6 migration: captured responses. The table is new, so only
        // the metadata column has to be added.
        if !column_exists(&tx, "meta", "examples_mode")? {
            tx.execute_batch("ALTER TABLE meta ADD COLUMN examples_mode TEXT;")?;
        }
        if version != SCHEMA_VERSION {
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        tx.commit()?;
        Ok(())
    }
}

impl Store {
    /// Open (or initialize) the state database at `path`.
    ///
    /// Parent directories are created automatically, the database is switched
    /// to WAL mode, pragmas are applied, and the schema is migrated up to
    /// [`SCHEMA_VERSION`].
    pub fn open(path: impl AsRef<Path>) -> StoreResult<Self> {
        let path = path.as_ref();
        let is_memory = path == Path::new(":memory:");
        if !is_memory
            && let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let mut conn = Connection::open(path)?;
        conn.busy_timeout(DEFAULT_BUSY_TIMEOUT)?;
        let journal_mode: String =
            conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        if !is_memory && !journal_mode.eq_ignore_ascii_case("wal") {
            return Err(StoreError::InvalidValue(format!(
                "expected SQLite WAL journal mode, got {journal_mode:?}"
            )));
        }
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA recursive_triggers = ON;
             PRAGMA synchronous = NORMAL;
             PRAGMA secure_delete = ON;",
        )?;

        Self::init_schema(&mut conn)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// Alias for [`Store::open`], emphasizing first-time workspace setup.
    pub fn init(path: impl AsRef<Path>) -> StoreResult<Self> {
        Self::open(path)
    }

    /// Open (or initialize) `<repo_root>/.nasca/state.db`.
    pub fn open_workspace(repo_root: impl AsRef<Path>) -> StoreResult<Self> {
        Self::open(repo_root.as_ref().join(".nasca").join("state.db"))
    }

    /// Path to the opened database file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Current schema version from `PRAGMA user_version`.
    pub fn schema_version(&self) -> StoreResult<i32> {
        let version = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        Ok(version)
    }

    /// Write the single workspace metadata row, replacing any previous row.
    pub fn set_meta(&mut self, meta: &Meta) -> StoreResult<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        set_meta_on(&tx, meta)?;
        tx.commit()?;
        Ok(())
    }

    /// Read the workspace metadata row, if initialized.
    pub fn get_meta(&self) -> StoreResult<Option<Meta>> {
        read_meta_on(&self.conn)
    }

    /// Insert a task or update its discovery fields if the id already exists.
    ///
    /// Upserts preserve `status`, `claim_id`, and `claimed_at`, so re-running
    /// discovery never loses claimed or completed work. The supplied status is
    /// used only when the task is first inserted.
    pub fn enqueue_task(&mut self, task: &Task) -> StoreResult<()> {
        enqueue_task_on(&self.conn, task)
    }

    /// Insert or update a requeue task, reopening terminal rows.
    ///
    /// See [`StoreTx::enqueue_requeue_task`]: `done`/`excluded` rows become
    /// `pending` with their lease cleared; pending/claimed rows keep status
    /// and lease while their payload/discovery fields are updated.
    pub fn enqueue_requeue_task(&mut self, task: &Task) -> StoreResult<()> {
        enqueue_requeue_task_on(&self.conn, task)
    }

    /// Set a task's lifecycle status and clear any lease/claim metadata.
    ///
    /// Used by discover's schema reachability parking/re-enable transitions
    /// (`pending` <-> `excluded`); callers choose which existing statuses to
    /// transition.
    pub fn set_task_status(&mut self, task_id: &str, status: TaskStatus) -> StoreResult<bool> {
        set_task_status_on(&self.conn, task_id, status)
    }

    /// Fetch a task by id.
    pub fn get_task(&self, task_id: &str) -> StoreResult<Option<Task>> {
        let task = self
            .conn
            .query_row(
                "SELECT id, kind, target_key, transport, discovery_source, status,
                        claim_id, claimed_at, lease_secs, payload_json
                 FROM tasks WHERE id = ?1",
                params![task_id],
                task_from_row,
            )
            .optional()?;
        Ok(task)
    }

    /// List tasks in insertion order, optionally filtered by kind and status.
    pub fn list_tasks(
        &self,
        kind: Option<TaskKind>,
        status: Option<TaskStatus>,
    ) -> StoreResult<Vec<Task>> {
        list_tasks_on(&self.conn, kind, status)
    }

    /// Total number of tasks.
    pub fn count_tasks(&self) -> StoreResult<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get(0))?;
        usize::try_from(count)
            .map_err(|_| StoreError::InvalidValue("negative task count".to_owned()))
    }
}

/// Copy `<repo_root>/.nasca/state.db` to `target` without writing to the
/// source workspace.
///
/// When the database has no `-wal` side file it is opened with
/// `SQLITE_OPEN_READ_ONLY` through an `immutable=1` URI and copied with SQLite
/// `VACUUM INTO`: no WAL pragma, schema migration, checkpoint, lock, or side
/// file ever touches the user's workspace, so the source may live in a
/// read-only directory.
///
/// If a `-wal` file exists, SQLite readers would have to write shared-memory
/// read marks, so the database files are copied into a staging directory beside
/// `target` and vacuumed from the copy instead. That fallback reads the files
/// without a lock and is best-effort if some other process is writing at the
/// same instant; it never opens the source through SQLite.
///
/// `target` must be in a writable scratch location and is replaced if it
/// already exists.
pub fn backup_workspace_read_only(repo_root: &Path, target: &Path) -> StoreResult<()> {
    let source = repo_root.join(".nasca").join("state.db");
    if target.exists() {
        fs::remove_file(target)?;
    }
    if !sidecar(&source, "-wal").is_file() && vacuum_immutable(&source, target).is_ok() {
        return Ok(());
    }
    if target.exists() {
        fs::remove_file(target)?;
    }
    let staging = target
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("state-copy");
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging)?;
    let copied = staging.join("state.db");
    let result = (|| -> StoreResult<()> {
        fs::copy(&source, &copied)?;
        for suffix in ["-wal", "-shm"] {
            let from = sidecar(&source, suffix);
            if from.is_file() {
                fs::copy(&from, sidecar(&copied, suffix))?;
            }
        }
        let conn = Connection::open(&copied)?;
        conn.busy_timeout(DEFAULT_BUSY_TIMEOUT)?;
        vacuum_into(&conn, target)
    })();
    let _ = fs::remove_dir_all(&staging);
    result
}

pub(super) fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

pub(super) fn vacuum_immutable(source: &Path, target: &Path) -> StoreResult<()> {
    let url = url::Url::from_file_path(source).map_err(|()| {
        StoreError::InvalidValue(format!(
            "workspace path is not an absolute file path: {}",
            source.display()
        ))
    })?;
    let uri = format!("{url}?mode=ro&immutable=1");
    let conn = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    conn.busy_timeout(DEFAULT_BUSY_TIMEOUT)?;
    vacuum_into(&conn, target)
}

pub(super) fn vacuum_into(conn: &Connection, target: &Path) -> StoreResult<()> {
    let target = target.to_str().ok_or_else(|| {
        StoreError::InvalidValue(format!(
            "backup target is not valid UTF-8: {}",
            target.display()
        ))
    })?;
    conn.execute("VACUUM INTO ?1", [target])?;
    Ok(())
}
