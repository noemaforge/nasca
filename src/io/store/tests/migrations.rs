use tempfile::tempdir;

use super::super::*;

#[test]
fn a_store_in_use_is_not_said_to_be_cleared() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let store = Store::open(&path).expect("store");
    store.clear_deleted().expect("cleared");
    store
        .conn
        .busy_timeout(std::time::Duration::ZERO)
        .expect("timeout");
    let other = Connection::open(&path).expect("other");
    other.execute_batch("BEGIN IMMEDIATE").expect("write lock");
    assert!(store.clear_deleted().is_err());
    other.execute_batch("ROLLBACK").expect("unlock");
    store.clear_deleted().expect("cleared");
}
#[test]
fn open_initializes_wal_schema_and_workspace() {
    let dir = tempdir().expect("tempdir");
    let store = Store::open_workspace(dir.path()).expect("open workspace");
    let expected_path = dir.path().join(".nasca").join("state.db");
    assert_eq!(store.path(), expected_path);
    assert!(expected_path.exists());
    assert_eq!(
        store.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );

    let journal_mode: String = store
        .conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("journal mode");
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

    let foreign_keys: i64 = store
        .conn
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .expect("foreign keys");
    assert_eq!(foreign_keys, 1);

    let recursive_triggers: i64 = store
        .conn
        .query_row("PRAGMA recursive_triggers", [], |row| row.get(0))
        .expect("recursive triggers");
    assert_eq!(recursive_triggers, 1);

    let tables: Vec<String> = store
        .conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .expect("prepare tables")
        .query_map([], |row| row.get(0))
        .expect("query tables")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("collect tables");
    for expected in [
        "captured_examples",
        "drops",
        "meta",
        "probe_runs",
        "tasks",
        "verified_fragments",
    ] {
        assert!(
            tables.iter().any(|name| name == expected),
            "missing table {expected}"
        );
    }
    drop(store);

    // Reopening an initialized database is idempotent.
    let reopened = Store::open(&expected_path).expect("reopen store");
    assert_eq!(
        reopened.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    let reopened_recursive: i64 = reopened
        .conn
        .query_row("PRAGMA recursive_triggers", [], |row| row.get(0))
        .expect("reopened recursive triggers");
    assert_eq!(reopened_recursive, 1);
}
#[test]
fn open_rejects_newer_schema_version() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let conn = Connection::open(&path).expect("open raw db");
    conn.pragma_update(None, "user_version", 99)
        .expect("set user_version");
    drop(conn);

    let err = Store::open(&path).expect_err("should reject newer schema");
    assert!(matches!(
        err,
        StoreError::UnsupportedSchemaVersion {
            found: 99,
            supported: SCHEMA_VERSION
        }
    ));
}
#[test]
fn migrates_v1_verified_fragments_schema() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let conn = Connection::open(&path).expect("open raw db");
    conn.execute_batch(
        "CREATE TABLE verified_fragments (
                 task_id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL,
                 target_key TEXT NOT NULL,
                 fragment_json TEXT NOT NULL,
                 evidence_json TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             PRAGMA user_version = 1;",
    )
    .expect("create v1 schema");
    drop(conn);

    let mut store = Store::open(&path).expect("migrate v1 store");
    assert_eq!(
        store.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    let fragment = VerifiedFragment {
        task_id: "schema:RunSummary".to_owned(),
        kind: "schema".to_owned(),
        target_key: "RunSummary".to_owned(),
        fragment_json: "{}".to_owned(),
        evidence_json: "{}".to_owned(),
        kept_element_count: 4,
        updated_at: format_timestamp(1_000),
        verified_commit: String::new(),
        nasca_version: String::new(),
        verified_at: String::new(),
    };
    store
        .upsert_verified_fragment(&fragment)
        .expect("store fragment after migration");
    assert_eq!(store.count_kept_elements().expect("kept elements"), 4);
}
#[test]
fn migrates_full_v2_schema_preserving_all_rows_and_provenance_columns() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let conn = Connection::open(&path).expect("open raw db");
    let legacy_time = format_timestamp(1_234);
    conn.execute_batch(
        "CREATE TABLE meta (
                 repo_path TEXT PRIMARY KEY,
                 git_commit TEXT NOT NULL,
                 adapters_json TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE TABLE tasks (
                 id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL CHECK (kind IN ('schema', 'route', 'requeue')),
                 target_key TEXT NOT NULL,
                 transport TEXT,
                 discovery_source TEXT,
                 status TEXT NOT NULL CHECK (status IN ('pending', 'claimed', 'done', 'excluded')),
                 claim_id TEXT,
                 claimed_at TEXT,
                 payload_json TEXT
             );
             CREATE INDEX idx_tasks_kind_status ON tasks (kind, status);
             CREATE INDEX idx_tasks_status_claimed_at ON tasks (status, claimed_at);
             CREATE TABLE verified_fragments (
                 task_id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL,
                 target_key TEXT NOT NULL,
                 fragment_json TEXT NOT NULL,
                 evidence_json TEXT NOT NULL,
                 kept_element_count INTEGER NOT NULL DEFAULT 1,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE drops (
                 id INTEGER PRIMARY KEY,
                 task_id TEXT NOT NULL,
                 element_kind TEXT NOT NULL,
                 pointer TEXT NOT NULL,
                 drop_reason TEXT NOT NULL,
                 citation_json TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE INDEX idx_drops_task_id ON drops (task_id);
             CREATE TRIGGER drops_no_update
             BEFORE UPDATE ON drops
             BEGIN
                 SELECT RAISE(ABORT, 'drops table is append-only');
             END;
             CREATE TRIGGER drops_no_delete
             BEFORE DELETE ON drops
             BEGIN
                 SELECT RAISE(ABORT, 'drops table is append-only');
             END;
             CREATE TABLE probe_runs (
                 id INTEGER PRIMARY KEY,
                 base_url TEXT NOT NULL,
                 started_at TEXT NOT NULL,
                 finished_at TEXT,
                 summary_json TEXT
             );
             PRAGMA user_version = 2;",
    )
    .expect("create full v2 schema");
    conn.execute(
        "INSERT INTO meta (repo_path, git_commit, adapters_json, created_at)
             VALUES (?1, ?2, ?3, ?4)",
        params!["/repo", "oldsha", r#"["rust-axum"]"#, legacy_time],
    )
    .expect("seed meta");
    conn.execute(
        "INSERT INTO tasks (
                 id, kind, target_key, transport, discovery_source, status,
                 claim_id, claimed_at, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            "schema:RunSummary",
            "schema",
            "RunSummary",
            Option::<String>::None,
            "adapter_static",
            "pending",
            Option::<String>::None,
            Option::<String>::None,
            Option::<String>::None
        ],
    )
    .expect("seed task");
    conn.execute(
        "INSERT INTO verified_fragments (
                 task_id, kind, target_key, fragment_json, evidence_json,
                 kept_element_count, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            "schema:RunSummary",
            "schema",
            "RunSummary",
            r#"{"kind":"schema"}"#,
            r#"{"kept":[]}"#,
            3,
            legacy_time
        ],
    )
    .expect("seed v2 fragment row");
    conn.execute(
        "INSERT INTO drops (
                 task_id, element_kind, pointer, drop_reason, citation_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            "schema:RunSummary",
            "requestField",
            "/components/schemas/RunSummary/properties/old",
            "fileMissing",
            "null",
            legacy_time
        ],
    )
    .expect("seed drop");
    conn.execute(
        "INSERT INTO probe_runs (
                 base_url, started_at, finished_at, summary_json
             ) VALUES (?1, ?2, ?3, ?4)",
        params!["http://127.0.0.1:9", legacy_time, legacy_time, "{}"],
    )
    .expect("seed probe run");
    drop(conn);

    let mut store = Store::open(&path).expect("migrate v2 store");
    assert_eq!(
        store.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    let meta = store.get_meta().expect("get meta").expect("meta row");
    assert_eq!(meta.repo_path, "/repo");
    assert_eq!(meta.git_commit, "oldsha");
    assert_eq!(meta.adapters_json, r#"["rust-axum"]"#);
    assert_eq!(meta.created_at, legacy_time);
    assert_eq!(meta.spec_title, None);
    assert_eq!(meta.spec_version, None);
    assert_eq!(meta.servers_json, None);
    assert_eq!(meta.emitted_outputs_json, None);
    let tasks = store.list_tasks(None, None).expect("list tasks");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].id, "schema:RunSummary");
    let drops = store.list_drops().expect("list drops");
    assert_eq!(drops.len(), 1);
    assert_eq!(
        drops[0].pointer,
        "/components/schemas/RunSummary/properties/old"
    );
    let runs = store.list_probe_runs().expect("list probe runs");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].base_url, "http://127.0.0.1:9");

    let rows = store.list_verified_fragments().expect("list migrated rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].task_id, "schema:RunSummary");
    assert_eq!(rows[0].kept_element_count, 3);
    assert_eq!(rows[0].updated_at, legacy_time);
    assert_eq!(rows[0].verified_commit, "");
    assert_eq!(rows[0].nasca_version, "");
    assert_eq!(rows[0].verified_at, legacy_time);

    // Append-only drop trigger remains intact after migration.
    let update = store.conn.execute(
        "UPDATE drops SET pointer = '/changed' WHERE task_id = 'schema:RunSummary'",
        [],
    );
    assert!(update.is_err(), "drops must stay append-only");

    let mut row = rows[0].clone();
    row.verified_commit = "abc123".to_owned();
    row.nasca_version = "0.1.0".to_owned();
    row.verified_at = format_timestamp(2_000);
    store
        .upsert_verified_fragment(&row)
        .expect("upsert migrated row");
    let fetched = store
        .get_verified_fragment("schema:RunSummary")
        .expect("get")
        .expect("row");
    assert_eq!(fetched.verified_commit, "abc123");
    assert_eq!(fetched.nasca_version, "0.1.0");
    assert_eq!(fetched.verified_at, format_timestamp(2_000));
    assert_eq!(fetched.kept_element_count, 3);
}
#[test]
fn migrates_v3_meta_table_to_v4_preserving_rows() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let conn = Connection::open(&path).expect("open raw db");
    let legacy_time = format_timestamp(1_567);
    conn.execute_batch(
        "CREATE TABLE meta (
                 repo_path TEXT PRIMARY KEY,
                 git_commit TEXT NOT NULL,
                 adapters_json TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE TABLE tasks (
                 id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL CHECK (kind IN ('schema', 'route', 'requeue')),
                 target_key TEXT NOT NULL,
                 transport TEXT,
                 discovery_source TEXT,
                 status TEXT NOT NULL CHECK (status IN ('pending', 'claimed', 'done', 'excluded')),
                 claim_id TEXT,
                 claimed_at TEXT,
                 payload_json TEXT
             );
             CREATE INDEX idx_tasks_kind_status ON tasks (kind, status);
             CREATE INDEX idx_tasks_status_claimed_at ON tasks (status, claimed_at);
             CREATE TABLE verified_fragments (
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
             CREATE TABLE drops (
                 id INTEGER PRIMARY KEY,
                 task_id TEXT NOT NULL,
                 element_kind TEXT NOT NULL,
                 pointer TEXT NOT NULL,
                 drop_reason TEXT NOT NULL,
                 citation_json TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE INDEX idx_drops_task_id ON drops (task_id);
             CREATE TRIGGER drops_no_update
             BEFORE UPDATE ON drops
             BEGIN
                 SELECT RAISE(ABORT, 'drops table is append-only');
             END;
             CREATE TRIGGER drops_no_delete
             BEFORE DELETE ON drops
             BEGIN
                 SELECT RAISE(ABORT, 'drops table is append-only');
             END;
             CREATE TABLE probe_runs (
                 id INTEGER PRIMARY KEY,
                 base_url TEXT NOT NULL,
                 started_at TEXT NOT NULL,
                 finished_at TEXT,
                 summary_json TEXT
             );
             PRAGMA user_version = 3;",
    )
    .expect("create full v3 schema");
    conn.execute(
        "INSERT INTO meta (repo_path, git_commit, adapters_json, created_at)
             VALUES (?1, ?2, ?3, ?4)",
        params!["/repo", "v3sha", r#"["python-ha"]"#, legacy_time],
    )
    .expect("seed v3 meta");
    conn.execute(
        "INSERT INTO verified_fragments (
                 task_id, kind, target_key, fragment_json, evidence_json,
                 kept_element_count, updated_at, verified_commit,
                 nasca_version, verified_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            "schema:Thing",
            "schema",
            "Thing",
            r#"{"kind":"schema"}"#,
            r#"{"kept":[]}"#,
            2,
            legacy_time,
            "deadbeef",
            "0.1.0",
            legacy_time
        ],
    )
    .expect("seed v3 fragment");
    drop(conn);

    let mut store = Store::open(&path).expect("migrate v3 store");
    assert_eq!(
        store.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    for column in [
        "spec_title",
        "spec_version",
        "servers_json",
        "emitted_outputs_json",
    ] {
        assert!(
            column_exists(&store.conn, "meta", column).expect("column check"),
            "v3->v4 migration must add meta.{column}"
        );
    }
    let meta = store.get_meta().expect("get meta").expect("meta row");
    assert_eq!(meta.repo_path, "/repo");
    assert_eq!(meta.git_commit, "v3sha");
    assert_eq!(meta.adapters_json, r#"["python-ha"]"#);
    assert_eq!(meta.created_at, legacy_time);
    assert_eq!(meta.spec_title, None);
    assert_eq!(meta.spec_version, None);
    assert_eq!(meta.servers_json, None);
    assert_eq!(meta.emitted_outputs_json, None);

    let fragment = store
        .get_verified_fragment("schema:Thing")
        .expect("get fragment")
        .expect("fragment row");
    assert_eq!(fragment.kept_element_count, 2);
    assert_eq!(fragment.verified_commit, "deadbeef");
    assert_eq!(fragment.nasca_version, "0.1.0");
    assert_eq!(fragment.verified_at, legacy_time);

    // New v4 columns round-trip on the migrated row.
    let mut updated = meta;
    updated.spec_title = Some("Migrated API".to_owned());
    updated.spec_version = Some("4.0.0".to_owned());
    updated.servers_json = Some(r#"["https://migrated.example.com"]"#.to_owned());
    updated.emitted_outputs_json =
        Some(r#"{"/repo":{"openapi_sha256":"x","evidence_sha256":"y"}}"#.to_owned());
    store.set_meta(&updated).expect("set migrated meta");
    assert_eq!(store.get_meta().expect("get meta"), Some(updated));

    // Reopening the already-migrated database is a no-op that keeps the data.
    drop(store);
    let reopened = Store::open(&path).expect("reopen migrated store");
    assert_eq!(
        reopened.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    assert_eq!(
        reopened
            .get_meta()
            .expect("get meta")
            .expect("meta row")
            .spec_title,
        Some("Migrated API".to_owned())
    );
}
#[test]
fn migrates_v4_tasks_lease_secs_preserving_rows_with_default() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("state.db");
    let conn = Connection::open(&path).expect("open raw db");
    let claimed_at = format_timestamp(1_000);
    conn.execute_batch(
        "CREATE TABLE meta (
                 repo_path TEXT PRIMARY KEY,
                 git_commit TEXT NOT NULL,
                 adapters_json TEXT NOT NULL,
                 created_at TEXT NOT NULL,
                 spec_title TEXT,
                 spec_version TEXT,
                 servers_json TEXT,
                 emitted_outputs_json TEXT
             );
             CREATE TABLE tasks (
                 id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL CHECK (kind IN ('schema', 'route', 'requeue')),
                 target_key TEXT NOT NULL,
                 transport TEXT,
                 discovery_source TEXT,
                 status TEXT NOT NULL CHECK (status IN ('pending', 'claimed', 'done', 'excluded')),
                 claim_id TEXT,
                 claimed_at TEXT,
                 payload_json TEXT
             );
             CREATE INDEX idx_tasks_kind_status ON tasks (kind, status);
             CREATE INDEX idx_tasks_status_claimed_at ON tasks (status, claimed_at);
             CREATE TABLE verified_fragments (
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
             CREATE TABLE drops (
                 id INTEGER PRIMARY KEY,
                 task_id TEXT NOT NULL,
                 element_kind TEXT NOT NULL,
                 pointer TEXT NOT NULL,
                 drop_reason TEXT NOT NULL,
                 citation_json TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE INDEX idx_drops_task_id ON drops (task_id);
             CREATE TABLE probe_runs (
                 id INTEGER PRIMARY KEY,
                 base_url TEXT NOT NULL,
                 started_at TEXT NOT NULL,
                 finished_at TEXT,
                 summary_json TEXT
             );
             PRAGMA user_version = 4;",
    )
    .expect("create v4 schema");
    conn.execute(
        "INSERT INTO tasks (
                 id, kind, target_key, transport, discovery_source, status,
                 claim_id, claimed_at, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            "route:GET /v4",
            "route",
            "GET /v4",
            "http",
            "adapter_static",
            "claimed",
            "claim-v4",
            claimed_at,
            r#"{"v":4}"#
        ],
    )
    .expect("seed claimed v4 task");
    conn.execute(
        "INSERT INTO tasks (
                 id, kind, target_key, transport, discovery_source, status,
                 claim_id, claimed_at, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            "schema:Thing",
            "schema",
            "Thing",
            Option::<String>::None,
            "adapter_static",
            "pending",
            Option::<String>::None,
            Option::<String>::None,
            Option::<String>::None
        ],
    )
    .expect("seed pending v4 task");
    conn.execute(
        "INSERT INTO verified_fragments (
                 task_id, kind, target_key, fragment_json, evidence_json,
                 kept_element_count, updated_at, verified_commit,
                 nasca_version, verified_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            "route:GET /v4",
            "route",
            "GET /v4",
            "{}",
            r#"{"kept":[]}"#,
            1,
            claimed_at,
            "deadbeef",
            "0.1.0",
            claimed_at
        ],
    )
    .expect("seed v4 fragment");
    drop(conn);

    let mut store = Store::open(&path).expect("migrate v4 store");
    assert_eq!(store.get_meta().expect("meta"), None);
    assert!(store.list_captured_examples().expect("captured").is_empty());
    assert_eq!(
        store.schema_version().expect("schema version"),
        SCHEMA_VERSION
    );
    assert!(
        column_exists(&store.conn, "tasks", "lease_secs").expect("column check"),
        "v4->v5 migration must add tasks.lease_secs"
    );
    let claimed = store
        .get_task("route:GET /v4")
        .expect("get claimed task")
        .expect("claimed task preserved");
    assert_eq!(claimed.status, TaskStatus::Claimed);
    assert_eq!(claimed.claim_id.as_deref(), Some("claim-v4"));
    assert_eq!(claimed.claimed_at.as_deref(), Some(claimed_at.as_str()));
    assert_eq!(claimed.lease_secs, DEFAULT_LEASE_TTL_SECS);
    assert_eq!(claimed.payload_json.as_deref(), Some(r#"{"v":4}"#));
    let pending = store
        .get_task("schema:Thing")
        .expect("get pending task")
        .expect("pending task preserved");
    assert_eq!(pending.status, TaskStatus::Pending);
    assert_eq!(pending.lease_secs, DEFAULT_LEASE_TTL_SECS);
    let fragment = store
        .get_verified_fragment("route:GET /v4")
        .expect("get fragment")
        .expect("fragment preserved");
    assert_eq!(fragment.verified_commit, "deadbeef");

    // The migrated claimed row is still renewable/completable with the
    // default lease before its original expiry.
    let renewed = store
        .renew_claim_at("claim-v4", None, 1_100)
        .expect("renew migrated claim");
    assert_eq!(renewed.task_ids, vec!["route:GET /v4".to_owned()]);
    assert_eq!(renewed.lease_ttl_secs, DEFAULT_LEASE_TTL_SECS);
    assert_eq!(
        renewed.lease_expires_at,
        format_timestamp(1_100 + DEFAULT_LEASE_TTL_SECS)
    );
}
