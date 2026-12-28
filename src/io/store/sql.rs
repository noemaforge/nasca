//! Low-level SQLite statement and row-mapping helpers.

use super::*;

pub(super) fn list_tasks_on(
    conn: &Connection,
    kind: Option<TaskKind>,
    status: Option<TaskStatus>,
) -> StoreResult<Vec<Task>> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, target_key, transport, discovery_source, status,
                claim_id, claimed_at, lease_secs, payload_json
         FROM tasks
         WHERE (?1 IS NULL OR kind = ?1)
           AND (?2 IS NULL OR status = ?2)
         ORDER BY rowid",
    )?;
    let rows = stmt.query_map(
        params![kind.map(TaskKind::as_str), status.map(TaskStatus::as_str)],
        task_from_row,
    )?;
    let tasks = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(tasks)
}

pub(super) fn list_probe_runs_on(conn: &Connection) -> StoreResult<Vec<ProbeRun>> {
    let mut stmt = conn.prepare(
        "SELECT id, base_url, started_at, finished_at, summary_json
         FROM probe_runs ORDER BY id",
    )?;
    let rows = stmt.query_map([], probe_run_from_row)?;
    let runs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(runs)
}

pub(super) fn list_captured_examples_on(conn: &Connection) -> StoreResult<Vec<CapturedExample>> {
    let mut stmt = conn.prepare(
        "SELECT pointer, step, run, captured_at, body_json
         FROM captured_examples ORDER BY pointer, step",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(CapturedExample {
            pointer: row.get(0)?,
            step: row.get(1)?,
            run: row.get(2)?,
            captured_at: row.get(3)?,
            body_json: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub(super) fn read_meta_on(conn: &Connection) -> StoreResult<Option<Meta>> {
    let meta = conn
        .query_row(
            "SELECT repo_path, git_commit, adapters_json, created_at,
                    spec_title, spec_version, servers_json, emitted_outputs_json,
                    examples_mode
             FROM meta LIMIT 1",
            [],
            |row| {
                Ok(Meta {
                    repo_path: row.get(0)?,
                    git_commit: row.get(1)?,
                    adapters_json: row.get(2)?,
                    created_at: row.get(3)?,
                    spec_title: row.get(4)?,
                    spec_version: row.get(5)?,
                    servers_json: row.get(6)?,
                    emitted_outputs_json: row.get(7)?,
                    examples_mode: row.get(8)?,
                })
            },
        )
        .optional()?;
    Ok(meta)
}

pub(super) fn set_meta_on(conn: &Connection, meta: &Meta) -> StoreResult<()> {
    conn.execute("DELETE FROM meta", [])?;
    conn.execute(
        "INSERT INTO meta (
             repo_path, git_commit, adapters_json, created_at,
             spec_title, spec_version, servers_json, emitted_outputs_json,
             examples_mode
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            meta.repo_path,
            meta.git_commit,
            meta.adapters_json,
            meta.created_at,
            meta.spec_title,
            meta.spec_version,
            meta.servers_json,
            meta.emitted_outputs_json,
            meta.examples_mode
        ],
    )?;
    Ok(())
}

pub(super) fn column_exists(conn: &Connection, table: &str, column: &str) -> StoreResult<bool> {
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn validate_lease_ttl(lease_ttl_secs: i64) -> StoreResult<()> {
    if !(MIN_LEASE_TTL_SECS..=MAX_LEASE_TTL_SECS).contains(&lease_ttl_secs) {
        return Err(StoreError::InvalidValue(format!(
            "lease_ttl_secs must be between {MIN_LEASE_TTL_SECS} and \
             {MAX_LEASE_TTL_SECS}, got {lease_ttl_secs}"
        )));
    }
    Ok(())
}

pub(super) fn enqueue_task_on(conn: &Connection, task: &Task) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO tasks (
             id, kind, target_key, transport, discovery_source, status,
             claim_id, claimed_at, lease_secs, payload_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
             kind = excluded.kind,
             target_key = excluded.target_key,
             transport = excluded.transport,
             discovery_source = excluded.discovery_source,
             payload_json = excluded.payload_json",
        params![
            task.id,
            task.kind.as_str(),
            task.target_key,
            task.transport,
            task.discovery_source,
            task.status.as_str(),
            task.claim_id,
            task.claimed_at,
            task.lease_secs,
            task.payload_json
        ],
    )?;
    Ok(())
}

pub(super) fn enqueue_requeue_task_on(conn: &Connection, task: &Task) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO tasks (
             id, kind, target_key, transport, discovery_source, status,
             claim_id, claimed_at, lease_secs, payload_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
             kind = excluded.kind,
             target_key = excluded.target_key,
             transport = excluded.transport,
             discovery_source = excluded.discovery_source,
             payload_json = excluded.payload_json,
             status = CASE
                 WHEN tasks.status IN ('done', 'excluded') THEN 'pending'
                 ELSE tasks.status
             END,
             claim_id = CASE
                 WHEN tasks.status IN ('done', 'excluded') THEN NULL
                 ELSE tasks.claim_id
             END,
             claimed_at = CASE
                 WHEN tasks.status IN ('done', 'excluded') THEN NULL
                 ELSE tasks.claimed_at
             END,
             lease_secs = CASE
                 WHEN tasks.status IN ('done', 'excluded') THEN ?11
                 ELSE tasks.lease_secs
             END",
        params![
            task.id,
            task.kind.as_str(),
            task.target_key,
            task.transport,
            task.discovery_source,
            task.status.as_str(),
            task.claim_id,
            task.claimed_at,
            task.lease_secs,
            task.payload_json,
            DEFAULT_LEASE_TTL_SECS
        ],
    )?;
    Ok(())
}

pub(super) fn set_task_status_on(
    conn: &Connection,
    task_id: &str,
    status: TaskStatus,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE tasks
         SET status = ?1, claim_id = NULL, claimed_at = NULL, lease_secs = ?2
         WHERE id = ?3",
        params![status.as_str(), DEFAULT_LEASE_TTL_SECS, task_id],
    )?;
    Ok(changed > 0)
}

pub(super) fn finish_task_on(
    conn: &Connection,
    task_id: &str,
    status: TaskStatus,
    claim_id: &str,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE tasks
         SET status = ?1, claim_id = NULL, claimed_at = NULL, lease_secs = ?4
         WHERE id = ?2 AND claim_id = ?3 AND status = 'claimed'",
        params![status.as_str(), task_id, claim_id, DEFAULT_LEASE_TTL_SECS],
    )?;
    Ok(changed > 0)
}

pub(super) fn upsert_fragment_on(
    conn: &Connection,
    fragment: &VerifiedFragment,
) -> StoreResult<()> {
    let kept_element_count = i64::try_from(fragment.kept_element_count)
        .map_err(|_| StoreError::InvalidValue("kept_element_count exceeds i64::MAX".to_owned()))?;
    conn.execute(
        "INSERT INTO verified_fragments (
             task_id, kind, target_key, fragment_json, evidence_json,
             kept_element_count, updated_at, verified_commit, nasca_version,
             verified_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(task_id) DO UPDATE SET
             kind = excluded.kind,
             target_key = excluded.target_key,
             fragment_json = excluded.fragment_json,
             evidence_json = excluded.evidence_json,
             kept_element_count = excluded.kept_element_count,
             updated_at = excluded.updated_at,
             verified_commit = excluded.verified_commit,
             nasca_version = excluded.nasca_version,
             verified_at = excluded.verified_at",
        params![
            fragment.task_id,
            fragment.kind,
            fragment.target_key,
            fragment.fragment_json,
            fragment.evidence_json,
            kept_element_count,
            fragment.updated_at,
            fragment.verified_commit,
            fragment.nasca_version,
            fragment.verified_at
        ],
    )?;
    Ok(())
}

pub(super) fn append_drop_on(conn: &Connection, drop: &DropRecord) -> StoreResult<i64> {
    conn.execute(
        "INSERT INTO drops (
             task_id, element_kind, pointer, drop_reason, citation_json, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            drop.task_id,
            drop.element_kind,
            drop.pointer,
            drop.drop_reason,
            drop.citation_json,
            drop.created_at
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub(super) fn insert_probe_run_on(conn: &Connection, run: &ProbeRun) -> StoreResult<i64> {
    if let Some(id) = run.id {
        conn.execute(
            "INSERT INTO probe_runs (id, base_url, started_at, finished_at, summary_json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id,
                run.base_url,
                run.started_at,
                run.finished_at,
                run.summary_json
            ],
        )?;
        Ok(id)
    } else {
        conn.execute(
            "INSERT INTO probe_runs (base_url, started_at, finished_at, summary_json)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                run.base_url,
                run.started_at,
                run.finished_at,
                run.summary_json
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }
}

pub(super) fn update_probe_run_on(conn: &Connection, run: &ProbeRun) -> StoreResult<bool> {
    let id = run
        .id
        .ok_or_else(|| StoreError::InvalidValue("probe run update requires an id".to_owned()))?;
    let changed = conn.execute(
        "UPDATE probe_runs
         SET base_url = ?1, started_at = ?2, finished_at = ?3, summary_json = ?4
         WHERE id = ?5",
        params![
            run.base_url,
            run.started_at,
            run.finished_at,
            run.summary_json,
            id
        ],
    )?;
    Ok(changed > 0)
}

pub(super) fn finish_probe_run_on(
    conn: &Connection,
    id: i64,
    finished_at: &str,
    summary_json: Option<&str>,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE probe_runs
         SET finished_at = ?1, summary_json = ?2
         WHERE id = ?3",
        params![finished_at, summary_json, id],
    )?;
    Ok(changed > 0)
}

pub(super) fn fragment_from_row(row: &Row<'_>) -> rusqlite::Result<VerifiedFragment> {
    let kept_element_count: i64 = row.get(5)?;
    let kept_element_count = usize::try_from(kept_element_count).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            5,
            rusqlite::types::Type::Integer,
            Box::new(StoreError::InvalidValue(
                "negative kept_element_count".to_owned(),
            )),
        )
    })?;
    Ok(VerifiedFragment {
        task_id: row.get(0)?,
        kind: row.get(1)?,
        target_key: row.get(2)?,
        fragment_json: row.get(3)?,
        evidence_json: row.get(4)?,
        kept_element_count,
        updated_at: row.get(6)?,
        verified_commit: row.get(7)?,
        nasca_version: row.get(8)?,
        verified_at: row.get(9)?,
    })
}

pub(super) fn task_from_row(row: &Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        kind: row.get(1)?,
        target_key: row.get(2)?,
        transport: row.get(3)?,
        discovery_source: row.get(4)?,
        status: row.get(5)?,
        claim_id: row.get(6)?,
        claimed_at: row.get(7)?,
        lease_secs: row.get(8)?,
        payload_json: row.get(9)?,
    })
}

pub(super) fn probe_run_from_row(row: &Row<'_>) -> rusqlite::Result<ProbeRun> {
    Ok(ProbeRun {
        id: Some(row.get(0)?),
        base_url: row.get(1)?,
        started_at: row.get(2)?,
        finished_at: row.get(3)?,
        summary_json: row.get(4)?,
    })
}

pub(super) fn generate_claim_id(now_secs: i64) -> String {
    static CLAIM_COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = CLAIM_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("claim-{}-{now_secs}-{nanos}-{seq}", std::process::id())
}
