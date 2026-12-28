//! Store methods for task claims, leases, fragments, drops, probe runs, and examples.

use super::*;

impl Store {
    /// Atomically claim the next pending or stale-claimed tasks using the
    /// default five-minute lease and the system clock.
    pub fn claim_batch(&mut self, kind: Option<TaskKind>, limit: usize) -> StoreResult<ClaimBatch> {
        self.claim_batch_at(kind, limit, DEFAULT_LEASE_TTL_SECS, unix_now())
    }

    /// Atomically claim the next pending or stale-claimed tasks.
    ///
    /// A claimed task is stale when its own persisted lease has elapsed:
    /// `claimed_at <= now_secs - lease_secs` (rows with no `claimed_at` are
    /// stale immediately). Newly claimed tasks record `lease_ttl_secs` as
    /// their lease for later stale checks, submit refreshes, and renewals.
    /// The whole select-and-update runs inside an `IMMEDIATE` transaction so
    /// concurrent claimers cannot receive the same task.
    pub fn claim_batch_at(
        &mut self,
        kind: Option<TaskKind>,
        limit: usize,
        lease_ttl_secs: i64,
        now_secs: i64,
    ) -> StoreResult<ClaimBatch> {
        validate_lease_ttl(lease_ttl_secs)?;
        if limit == 0 {
            return Err(StoreError::InvalidValue(
                "claim batch limit must be > 0".to_owned(),
            ));
        }
        let claim_id = generate_claim_id(now_secs);
        let claimed_at = format_timestamp(now_secs);
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut tasks = {
            let mut stmt = tx.prepare(
                "SELECT id, kind, target_key, transport, discovery_source, status,
                        claim_id, claimed_at, lease_secs, payload_json
                 FROM tasks
                 WHERE (
                     status = 'pending'
                     OR (
                         status = 'claimed'
                         AND (
                             claimed_at IS NULL
                             OR claimed_at <= strftime(
                                 '%Y-%m-%dT%H:%M:%SZ', ?1 - lease_secs, 'unixepoch'
                             )
                         )
                     )
                 )
                   AND (?2 IS NULL OR kind = ?2)
                 ORDER BY rowid
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(
                params![now_secs, kind.map(TaskKind::as_str), limit_i64],
                task_from_row,
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        for task in &mut tasks {
            tx.execute(
                "UPDATE tasks
                 SET status = 'claimed', claim_id = ?1, claimed_at = ?2, lease_secs = ?3
                 WHERE id = ?4",
                params![claim_id, claimed_at, lease_ttl_secs, task.id],
            )?;
            task.status = TaskStatus::Claimed;
            task.claim_id = Some(claim_id.clone());
            task.claimed_at = Some(claimed_at.clone());
            task.lease_secs = lease_ttl_secs;
        }
        tx.commit()?;

        Ok(ClaimBatch { claim_id, tasks })
    }

    /// Reset stale claims to `pending` using each task's persisted lease and
    /// the system clock.
    pub fn reclaim_stale_claims(&mut self) -> StoreResult<usize> {
        self.reclaim_stale_claims_at(DEFAULT_LEASE_TTL_SECS, unix_now())
    }

    /// Reset stale claims to `pending`, clearing their lease fields.
    ///
    /// Staleness uses each claimed task's persisted `lease_secs` (the TTL it
    /// was claimed or last renewed with), not the caller's `lease_ttl_secs`,
    /// which is validated for API compatibility and bounds-checking. Returns
    /// the number of reclaimed tasks.
    pub fn reclaim_stale_claims_at(
        &mut self,
        lease_ttl_secs: i64,
        now_secs: i64,
    ) -> StoreResult<usize> {
        validate_lease_ttl(lease_ttl_secs)?;
        let changed = self.conn.execute(
            "UPDATE tasks
             SET status = 'pending', claim_id = NULL, claimed_at = NULL,
                 lease_secs = ?2
             WHERE status = 'claimed'
               AND (
                   claimed_at IS NULL
                   OR claimed_at <= strftime(
                       '%Y-%m-%dT%H:%M:%SZ', ?1 - lease_secs, 'unixepoch'
                   )
               )",
            params![now_secs, DEFAULT_LEASE_TTL_SECS],
        )?;
        Ok(changed)
    }

    /// Mark a task `done` only if it is still claimed under `claim_id`.
    ///
    /// All completion paths require the lease `claim_id`; stale or wrong
    /// claims return `Ok(false)` and leave the task untouched.
    pub fn mark_done_for_claim(&mut self, task_id: &str, claim_id: &str) -> StoreResult<bool> {
        finish_task_on(&self.conn, task_id, TaskStatus::Done, claim_id)
    }

    /// Mark a task `excluded` only if it is still claimed under `claim_id`.
    ///
    /// Stale or wrong claims return `Ok(false)` and leave the task untouched.
    pub fn mark_excluded_for_claim(&mut self, task_id: &str, claim_id: &str) -> StoreResult<bool> {
        finish_task_on(&self.conn, task_id, TaskStatus::Excluded, claim_id)
    }

    /// Release every task currently claimed under `claim_id` back to
    /// `pending`, clearing its lease fields.
    ///
    /// Returns the number of tasks released. Tasks already finished under
    /// another status, or claimed under a different `claim_id`, are untouched.
    pub fn release_claim(&mut self, claim_id: &str) -> StoreResult<usize> {
        let changed = self.conn.execute(
            "UPDATE tasks
             SET status = 'pending', claim_id = NULL, claimed_at = NULL,
                 lease_secs = ?2
             WHERE claim_id = ?1 AND status = 'claimed'",
            params![claim_id, DEFAULT_LEASE_TTL_SECS],
        )?;
        Ok(changed)
    }

    /// Renew every task currently claimed under `claim_id` using the system
    /// clock, keeping each task's existing lease TTL.
    pub fn renew_claim(
        &mut self,
        claim_id: &str,
        lease_ttl_secs: Option<i64>,
    ) -> StoreResult<ClaimRenewal> {
        self.renew_claim_at(claim_id, lease_ttl_secs, unix_now())
    }

    /// Refresh `claimed_at` to `now_secs` for every task still `claimed`
    /// under `claim_id` (optionally replacing their lease TTL with
    /// `lease_ttl_secs`), returning the refreshed task ids and lease expiry.
    ///
    /// Returns [`StoreError::ClaimNotActive`] when no task is still claimed
    /// under the claim id or the lease has already expired (`claimed_at +
    /// lease_secs <= now_secs`): unknown, completed, released, expired, or
    /// already reclaimed claims cannot be renewed.
    pub fn renew_claim_at(
        &mut self,
        claim_id: &str,
        lease_ttl_secs: Option<i64>,
        now_secs: i64,
    ) -> StoreResult<ClaimRenewal> {
        if let Some(ttl) = lease_ttl_secs {
            validate_lease_ttl(ttl)?;
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let rows: Vec<(String, i64, Option<String>)> = {
            let mut stmt = tx.prepare(
                "SELECT id, lease_secs, claimed_at FROM tasks
                 WHERE claim_id = ?1 AND status = 'claimed'
                 ORDER BY rowid",
            )?;
            let rows = stmt.query_map(params![claim_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let expired = rows.is_empty()
            || rows.iter().any(|(_, lease_secs, claimed_at)| {
                claimed_at
                    .as_deref()
                    .and_then(parse_timestamp)
                    .is_none_or(|claimed| claimed.saturating_add(*lease_secs) <= now_secs)
            });
        if expired {
            return Err(StoreError::ClaimNotActive {
                claim_id: claim_id.to_owned(),
            });
        }
        let latest_claimed = rows
            .iter()
            .filter_map(|(_, _, claimed_at)| claimed_at.as_deref().and_then(parse_timestamp))
            .max()
            .unwrap_or(now_secs);
        let anchor = now_secs.max(latest_claimed);
        let claimed_at = format_timestamp(anchor);
        let effective_lease = lease_ttl_secs.unwrap_or(rows[0].1);
        if let Some(ttl) = lease_ttl_secs {
            tx.execute(
                "UPDATE tasks
                 SET claimed_at = ?1, lease_secs = ?2
                 WHERE claim_id = ?3 AND status = 'claimed'",
                params![claimed_at, ttl, claim_id],
            )?;
        } else {
            tx.execute(
                "UPDATE tasks
                 SET claimed_at = ?1
                 WHERE claim_id = ?2 AND status = 'claimed'",
                params![claimed_at, claim_id],
            )?;
        }
        tx.commit()?;
        Ok(ClaimRenewal {
            claim_id: claim_id.to_owned(),
            task_ids: rows.into_iter().map(|(id, _, _)| id).collect(),
            claimed_at,
            lease_ttl_secs: effective_lease,
            lease_expires_at: format_timestamp(anchor.saturating_add(effective_lease)),
        })
    }
}

impl Store {
    /// Insert or replace the verified fragment for a task.
    pub fn upsert_verified_fragment(&mut self, fragment: &VerifiedFragment) -> StoreResult<()> {
        upsert_fragment_on(&self.conn, fragment)
    }

    /// Fetch the verified fragment stored for a task.
    pub fn get_verified_fragment(&self, task_id: &str) -> StoreResult<Option<VerifiedFragment>> {
        let fragment = self
            .conn
            .query_row(
                "SELECT task_id, kind, target_key, fragment_json, evidence_json,
                        kept_element_count, updated_at, verified_commit, nasca_version,
                        verified_at
                 FROM verified_fragments WHERE task_id = ?1",
                params![task_id],
                fragment_from_row,
            )
            .optional()?;
        Ok(fragment)
    }

    /// Remove the verified fragment stored for a task, returning whether a
    /// row was deleted.
    ///
    /// Used by `nasca refresh` when a route or schema disappeared from the
    /// source: the retired elements are first appended to the append-only
    /// `drops` audit trail with reason `removed_since`, then the fragment row
    /// is removed so it can no longer reach the assembled spec.
    pub fn delete_verified_fragment(&mut self, task_id: &str) -> StoreResult<bool> {
        let changed = self.conn.execute(
            "DELETE FROM verified_fragments WHERE task_id = ?1",
            params![task_id],
        )?;
        Ok(changed > 0)
    }

    /// List all verified fragments ordered by task id.
    pub fn list_verified_fragments(&self) -> StoreResult<Vec<VerifiedFragment>> {
        let mut stmt = self.conn.prepare(
            "SELECT task_id, kind, target_key, fragment_json, evidence_json,
                    kept_element_count, updated_at, verified_commit, nasca_version,
                    verified_at
             FROM verified_fragments ORDER BY task_id",
        )?;
        let rows = stmt.query_map([], fragment_from_row)?;
        let fragments = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(fragments)
    }

    /// Number of `verified_fragments` rows (tasks with a kept fragment).
    ///
    /// This counts fragment rows, not kept elements. For `proposed == kept +
    /// dropped` accounting use [`Store::count_kept_elements`].
    pub fn count_verified_fragments(&self) -> StoreResult<usize> {
        self.scalar_count("SELECT COUNT(*) FROM verified_fragments", [])
    }

    /// Number of verified fragment rows for one task (0 or 1).
    pub fn count_verified_fragments_for_task(&self, task_id: &str) -> StoreResult<usize> {
        self.scalar_count(
            "SELECT COUNT(*) FROM verified_fragments WHERE task_id = ?1",
            params![task_id],
        )
    }

    /// Sum of `kept_element_count` across all verified fragments.
    ///
    /// Together with [`Store::count_drops`] this supports the citation-gate
    /// conservation check `proposed == kept + dropped`.
    pub fn count_kept_elements(&self) -> StoreResult<usize> {
        self.scalar_count(
            "SELECT COALESCE(SUM(kept_element_count), 0) FROM verified_fragments",
            [],
        )
    }

    /// Sum of `kept_element_count` for one task (0 when no fragment is stored).
    pub fn count_kept_elements_for_task(&self, task_id: &str) -> StoreResult<usize> {
        self.scalar_count(
            "SELECT COALESCE(SUM(kept_element_count), 0)
             FROM verified_fragments WHERE task_id = ?1",
            params![task_id],
        )
    }

    pub(super) fn scalar_count(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> StoreResult<usize> {
        let count: i64 = self.conn.query_row(sql, params, |row| row.get(0))?;
        usize::try_from(count)
            .map_err(|_| StoreError::InvalidValue("negative row count".to_owned()))
    }

    /// Append a drop record and return its assigned id.
    ///
    /// The `drops` table rejects updates, deletes, and `INSERT OR REPLACE`
    /// via triggers (with `PRAGMA recursive_triggers = ON`).
    pub fn append_drop(&mut self, drop: &DropRecord) -> StoreResult<i64> {
        append_drop_on(&self.conn, drop)
    }

    /// List all drop records in insertion order.
    pub fn list_drops(&self) -> StoreResult<Vec<DropRecord>> {
        self.query_drops(
            "SELECT id, task_id, element_kind, pointer, drop_reason, citation_json, created_at
             FROM drops ORDER BY id",
            [],
        )
    }

    /// List drop records for one task in insertion order.
    pub fn list_drops_for_task(&self, task_id: &str) -> StoreResult<Vec<DropRecord>> {
        self.query_drops(
            "SELECT id, task_id, element_kind, pointer, drop_reason, citation_json, created_at
             FROM drops WHERE task_id = ?1 ORDER BY id",
            params![task_id],
        )
    }

    pub(super) fn query_drops(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> StoreResult<Vec<DropRecord>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params, |row| {
            Ok(DropRecord {
                id: Some(row.get(0)?),
                task_id: row.get(1)?,
                element_kind: row.get(2)?,
                pointer: row.get(3)?,
                drop_reason: row.get(4)?,
                citation_json: row.get(5)?,
                created_at: row.get(6)?,
            })
        })?;
        let drops = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(drops)
    }

    /// Total number of dropped elements.
    pub fn count_drops(&self) -> StoreResult<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM drops", [], |row| row.get(0))?;
        usize::try_from(count)
            .map_err(|_| StoreError::InvalidValue("negative drop count".to_owned()))
    }

    /// Number of dropped elements for one task.
    pub fn count_drops_for_task(&self, task_id: &str) -> StoreResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM drops WHERE task_id = ?1",
            params![task_id],
            |row| row.get(0),
        )?;
        usize::try_from(count)
            .map_err(|_| StoreError::InvalidValue("negative drop count".to_owned()))
    }

    /// Insert a probe run and return its assigned id.
    ///
    /// If `run.id` is `Some`, that id is inserted explicitly; otherwise SQLite
    /// assigns the next rowid.
    pub fn insert_probe_run(&mut self, run: &ProbeRun) -> StoreResult<i64> {
        insert_probe_run_on(&self.conn, run)
    }

    /// Update an existing probe run, typically when it finishes.
    pub fn update_probe_run(&mut self, run: &ProbeRun) -> StoreResult<bool> {
        update_probe_run_on(&self.conn, run)
    }

    /// Mark a probe run finished with its completion timestamp and summary.
    pub fn finish_probe_run(
        &mut self,
        id: i64,
        finished_at: &str,
        summary_json: Option<&str>,
    ) -> StoreResult<bool> {
        finish_probe_run_on(&self.conn, id, finished_at, summary_json)
    }

    /// Fetch a probe run by id.
    pub fn get_probe_run(&self, id: i64) -> StoreResult<Option<ProbeRun>> {
        let run = self
            .conn
            .query_row(
                "SELECT id, base_url, started_at, finished_at, summary_json
                 FROM probe_runs WHERE id = ?1",
                params![id],
                probe_run_from_row,
            )
            .optional()?;
        Ok(run)
    }

    /// List all probe runs in insertion order.
    pub fn list_probe_runs(&self) -> StoreResult<Vec<ProbeRun>> {
        list_probe_runs_on(&self.conn)
    }

    /// The captured responses, by pointer and step.
    pub fn list_captured_examples(&self) -> StoreResult<Vec<CapturedExample>> {
        list_captured_examples_on(&self.conn)
    }

    /// Clear what was deleted from the files as well. The free space of a store
    /// that Nasca 0.7.0 or earlier wrote to can hold it, so the store is built
    /// anew, and then the write-ahead log is emptied. Fails when another
    /// connection prevents either. The log goes when the last connection closes,
    /// but nothing makes up for a store that was not built anew.
    pub fn clear_deleted(&self) -> StoreResult<()> {
        let rebuilt = self.conn.execute_batch("VACUUM");
        let busy: bool = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        rebuilt?;
        if busy {
            return Err(StoreError::InvalidValue(
                "another connection uses the write-ahead log".to_owned(),
            ));
        }
        Ok(())
    }
}
