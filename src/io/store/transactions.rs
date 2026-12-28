//! Store transactional submit/stage methods and `StoreTx` handle.

use super::*;

impl Store {
    /// Run `f` inside an `IMMEDIATE` SQLite transaction.
    ///
    /// The closure receives a transaction-scoped [`StoreTx`] exposing the
    /// mutating store operations. Returning `Ok` commits all changes; returning
    /// `Err` rolls back every statement executed by the closure.
    pub fn with_transaction<T>(
        &mut self,
        f: impl FnOnce(&mut StoreTx<'_>) -> StoreResult<T>,
    ) -> StoreResult<T> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut store_tx = StoreTx { tx };
        match f(&mut store_tx) {
            Ok(value) => {
                let StoreTx { tx } = store_tx;
                #[cfg(test)]
                if FAIL_NEXT_COMMIT.with(|flag| flag.replace(false)) {
                    let _ = tx.rollback();
                    return Err(StoreError::InvalidValue(
                        "injected commit failure".to_owned(),
                    ));
                }
                tx.commit()?;
                Ok(value)
            }
            Err(err) => {
                let StoreTx { tx } = store_tx;
                let _ = tx.rollback();
                Err(err)
            }
        }
    }

    /// Atomically store a verified fragment, append its drops, and mark the
    /// claimed task `done` using the system clock.
    ///
    /// All three steps commit together or roll back together. If `task_id` is
    /// not currently claimed under `claim_id`, returns
    /// [`StoreError::InvalidValue`] and persists nothing.
    pub fn submit_fragment(
        &mut self,
        fragment: &VerifiedFragment,
        drops: &[DropRecord],
        task_id: &str,
        claim_id: &str,
    ) -> StoreResult<SubmitOutcome> {
        self.submit_fragment_at(fragment, drops, task_id, claim_id, unix_now())
    }

    /// [`Store::submit_fragment`] with an explicit clock (`now_secs`) for
    /// deterministic lease-refresh tests.
    ///
    /// Refreshes `claimed_at` to `now_secs` for rows still claimed under
    /// `claim_id` (the completed task itself is now `done`, so this refreshes
    /// any co-claimed batch siblings). The returned `lease_expires_at` is
    /// computed with the completed task's persisted lease TTL.
    pub fn submit_fragment_at(
        &mut self,
        fragment: &VerifiedFragment,
        drops: &[DropRecord],
        task_id: &str,
        claim_id: &str,
        now_secs: i64,
    ) -> StoreResult<SubmitOutcome> {
        if fragment.task_id != task_id {
            return Err(StoreError::InvalidValue(format!(
                "fragment task_id {:?} does not match task {task_id:?}",
                fragment.task_id
            )));
        }
        self.with_transaction(|tx| {
            let task = tx
                .get_task(task_id)?
                .filter(|task| {
                    task.status == TaskStatus::Claimed && task.claim_id.as_deref() == Some(claim_id)
                })
                .ok_or_else(|| {
                    StoreError::InvalidValue(format!(
                        "task {task_id:?} is not claimed by {claim_id:?}"
                    ))
                })?;
            let anchor = lease_anchor(now_secs, task.claimed_at.as_deref());
            let lease_expires_at = format_timestamp(anchor.saturating_add(task.lease_secs));
            tx.upsert_verified_fragment(fragment)?;
            for drop in drops {
                tx.append_drop(drop)?;
            }
            if !tx.mark_done_for_claim(task_id, claim_id)? {
                return Err(StoreError::InvalidValue(format!(
                    "task {task_id:?} is not claimed by {claim_id:?}"
                )));
            }
            tx.refresh_claim_lease(claim_id, anchor)?;
            Ok(SubmitOutcome {
                task_id: task_id.to_owned(),
                drops_appended: drops.len(),
                lease_expires_at,
            })
        })
    }

    /// Atomically store a partially verified fragment (a submission with
    /// drops) and append its drops while leaving the task **claimed** under
    /// `claim_id` using the system clock.
    ///
    /// A drop-heavy submission stays claimed so the agent can resubmit a
    /// corrected fragment under the same claim; every submission refreshes
    /// `claimed_at` to the submission time using the task's persisted lease
    /// TTL, extending the lease. A stale-lease reclaim
    /// ([`Store::reclaim_stale_claims_at`]) still recovers the task to
    /// `pending` if the agent dies. Unlike [`Store::submit_fragment`],
    /// `task_id` names the task whose claim is verified (the completed
    /// canonical or requeue task) and may differ from `fragment.task_id`,
    /// which stays the canonical task the fragment row is attributed to. If
    /// `task_id` is not currently claimed under `claim_id`, returns
    /// [`StoreError::InvalidValue`] and persists nothing.
    pub fn stage_fragment(
        &mut self,
        fragment: &VerifiedFragment,
        drops: &[DropRecord],
        task_id: &str,
        claim_id: &str,
    ) -> StoreResult<SubmitOutcome> {
        self.stage_fragment_at(fragment, drops, task_id, claim_id, unix_now())
    }

    /// [`Store::stage_fragment`] with an explicit clock (`now_secs`) for
    /// deterministic lease-refresh tests.
    pub fn stage_fragment_at(
        &mut self,
        fragment: &VerifiedFragment,
        drops: &[DropRecord],
        task_id: &str,
        claim_id: &str,
        now_secs: i64,
    ) -> StoreResult<SubmitOutcome> {
        self.with_transaction(|tx| {
            let task = tx
                .get_task(task_id)?
                .filter(|task| {
                    task.status == TaskStatus::Claimed && task.claim_id.as_deref() == Some(claim_id)
                })
                .ok_or_else(|| {
                    StoreError::InvalidValue(format!(
                        "task {task_id:?} is not claimed by {claim_id:?}"
                    ))
                })?;
            let anchor = lease_anchor(now_secs, task.claimed_at.as_deref());
            let lease_expires_at = format_timestamp(anchor.saturating_add(task.lease_secs));
            tx.upsert_verified_fragment(fragment)?;
            for drop in drops {
                tx.append_drop(drop)?;
            }
            tx.refresh_claim_lease(claim_id, anchor)?;
            Ok(SubmitOutcome {
                task_id: task_id.to_owned(),
                drops_appended: drops.len(),
                lease_expires_at,
            })
        })
    }
}

impl StoreTx<'_> {
    /// Upsert a task inside the transaction.
    pub fn enqueue_task(&mut self, task: &Task) -> StoreResult<()> {
        enqueue_task_on(&self.tx, task)
    }

    /// Upsert a requeue task inside the transaction, reopening terminal rows.
    ///
    /// New rows are inserted with the provided status and lease fields. On
    /// conflict the discovery/payload fields are updated as with
    /// [`Self::enqueue_task`], but a terminal `done` or `excluded` row is
    /// reopened to `pending` with `claim_id`/`claimed_at` cleared so a rerun
    /// mismatch is claimable again. Pending and claimed rows keep their
    /// existing status and lease.
    pub fn enqueue_requeue_task(&mut self, task: &Task) -> StoreResult<()> {
        enqueue_requeue_task_on(&self.tx, task)
    }

    /// Set a task's lifecycle status and clear any lease/claim metadata
    /// inside the transaction. See [`Store::set_task_status`].
    pub fn set_task_status(&mut self, task_id: &str, status: TaskStatus) -> StoreResult<bool> {
        set_task_status_on(&self.tx, task_id, status)
    }

    /// List all verified fragments ordered by task id inside the transaction.
    pub fn list_verified_fragments(&self) -> StoreResult<Vec<VerifiedFragment>> {
        let mut stmt = self.tx.prepare(
            "SELECT task_id, kind, target_key, fragment_json, evidence_json,
                    kept_element_count, updated_at, verified_commit, nasca_version,
                    verified_at
             FROM verified_fragments ORDER BY task_id",
        )?;
        let rows = stmt.query_map([], fragment_from_row)?;
        let fragments = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(fragments)
    }

    /// Mark a claimed task `done` inside the transaction.
    pub fn mark_done_for_claim(&mut self, task_id: &str, claim_id: &str) -> StoreResult<bool> {
        finish_task_on(&self.tx, task_id, TaskStatus::Done, claim_id)
    }

    /// Mark a claimed task `excluded` inside the transaction.
    pub fn mark_excluded_for_claim(&mut self, task_id: &str, claim_id: &str) -> StoreResult<bool> {
        finish_task_on(&self.tx, task_id, TaskStatus::Excluded, claim_id)
    }

    /// Whether `task_id` is currently `claimed` under `claim_id`, leaving the
    /// lease untouched.
    ///
    /// Used when only a lease-holder check is needed — no status transition.
    pub fn claim_held(&self, task_id: &str, claim_id: &str) -> StoreResult<bool> {
        let held: i64 = self.tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks
              WHERE id = ?1 AND claim_id = ?2 AND status = 'claimed')",
            params![task_id, claim_id],
            |row| row.get(0),
        )?;
        Ok(held != 0)
    }

    /// Refresh `claimed_at` for rows still `claimed` under `claim_id`, leaving
    /// their status and lease TTL intact. The stored timestamp never moves
    /// backwards (it is clamped to `max(now_secs, claimed_at)`), so a clock
    /// step back cannot shorten a lease. Returns the number of refreshed rows.
    pub fn refresh_claim_lease(&mut self, claim_id: &str, now_secs: i64) -> StoreResult<usize> {
        let claimed_at = format_timestamp(now_secs);
        let changed = self.tx.execute(
            "UPDATE tasks
             SET claimed_at = CASE WHEN claimed_at > ?1 THEN claimed_at ELSE ?1 END
             WHERE claim_id = ?2 AND status = 'claimed'",
            params![claimed_at, claim_id],
        )?;
        Ok(changed)
    }

    /// List all tasks in insertion order inside the transaction.
    pub fn list_tasks(&self) -> StoreResult<Vec<Task>> {
        list_tasks_on(&self.tx, None, None)
    }

    /// List all probe runs in insertion order inside the transaction.
    pub fn list_probe_runs(&self) -> StoreResult<Vec<ProbeRun>> {
        list_probe_runs_on(&self.tx)
    }

    /// The captured responses, by pointer and step.
    pub fn list_captured_examples(&self) -> StoreResult<Vec<CapturedExample>> {
        list_captured_examples_on(&self.tx)
    }

    /// Keep a captured response in place of the one from an earlier run.
    pub fn put_captured_example(&mut self, example: &CapturedExample) -> StoreResult<()> {
        self.tx.execute(
            "INSERT OR REPLACE INTO captured_examples
                 (pointer, step, run, captured_at, body_json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                example.pointer,
                example.step,
                example.run,
                example.captured_at,
                example.body_json
            ],
        )?;
        Ok(())
    }

    /// Delete every captured response.
    pub fn delete_captured_examples(&mut self) -> StoreResult<()> {
        self.tx.execute("DELETE FROM captured_examples", [])?;
        Ok(())
    }

    /// Delete the response excerpts that probe mismatches left in requeue tasks,
    /// and return how many there were. The tasks stay as they are otherwise,
    /// with their status and lease.
    pub fn delete_response_excerpts(&mut self) -> StoreResult<usize> {
        // SQLite may test the conditions in any order, and `json_type` fails on
        // text that is not JSON.
        let deleted = self.tx.execute(
            "UPDATE tasks SET payload_json = json_remove(payload_json, '$.response_json')
             WHERE kind = 'requeue'
               AND CASE WHEN json_valid(payload_json)
                        THEN json_type(payload_json, '$.response_json') IS NOT NULL
                        ELSE 0 END",
            [],
        )?;
        Ok(deleted)
    }

    /// Read the workspace metadata row inside the transaction, if initialized.
    pub fn get_meta(&self) -> StoreResult<Option<Meta>> {
        read_meta_on(&self.tx)
    }

    /// Replace the workspace metadata row inside the transaction.
    pub fn set_meta(&mut self, meta: &Meta) -> StoreResult<()> {
        set_meta_on(&self.tx, meta)
    }

    /// Fetch a task by id inside the transaction.
    pub fn get_task(&self, task_id: &str) -> StoreResult<Option<Task>> {
        let task = self
            .tx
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

    /// Fetch the verified fragment stored for a task inside the transaction.
    pub fn get_verified_fragment(&self, task_id: &str) -> StoreResult<Option<VerifiedFragment>> {
        let fragment = self
            .tx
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

    /// Remove the verified fragment stored for a task inside the transaction.
    /// See [`Store::delete_verified_fragment`].
    pub fn delete_verified_fragment(&mut self, task_id: &str) -> StoreResult<bool> {
        let changed = self.tx.execute(
            "DELETE FROM verified_fragments WHERE task_id = ?1",
            params![task_id],
        )?;
        Ok(changed > 0)
    }

    /// Upsert a verified fragment inside the transaction.
    pub fn upsert_verified_fragment(&mut self, fragment: &VerifiedFragment) -> StoreResult<()> {
        upsert_fragment_on(&self.tx, fragment)
    }

    /// Append a drop record inside the transaction.
    pub fn append_drop(&mut self, drop: &DropRecord) -> StoreResult<i64> {
        append_drop_on(&self.tx, drop)
    }

    /// Insert a probe run inside the transaction.
    pub fn insert_probe_run(&mut self, run: &ProbeRun) -> StoreResult<i64> {
        insert_probe_run_on(&self.tx, run)
    }

    /// Update a probe run inside the transaction.
    pub fn update_probe_run(&mut self, run: &ProbeRun) -> StoreResult<bool> {
        update_probe_run_on(&self.tx, run)
    }

    /// Finish a probe run inside the transaction.
    pub fn finish_probe_run(
        &mut self,
        id: i64,
        finished_at: &str,
        summary_json: Option<&str>,
    ) -> StoreResult<bool> {
        finish_probe_run_on(&self.tx, id, finished_at, summary_json)
    }
}
