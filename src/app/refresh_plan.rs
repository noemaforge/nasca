use super::assemble::FragmentEvidence;
use super::assemble_plan::{
    ApplyAssemblyOutcome, apply_verification_mutations_tx, assembly_rows_unchanged,
};
use super::error::AppError;
use super::refresh::{
    REASON_DEPENDENCY_CHANGED, REASON_REMOVED_SINCE, REASON_SOURCE_CHANGED, RefreshInputs,
    RefreshOptions, RefreshPlan, RefreshSummary, RetiredTask, build_refresh_requeue_task,
    payload_shape, payload_source_files, row_citation_files, task_claim_active,
    task_excluded_reason,
};
use super::reverify::{ReverifyContext, reverify_rows};
use super::task_builders::{TaskPayload, schema_index_from_verified_fragments};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::adapters::{AdapterRegistry, REASON_UNREACHABLE_SCHEMA};
use crate::core::discovery::DiscoverySource;
use crate::io::citation_reader::citation_to_json_string;
use crate::io::store::{
    DropRecord, Meta, Store, StoreError, StoreTx, Task, TaskKind, TaskStatus, VerifiedFragment,
    format_timestamp, unix_now,
};

/// Build one refresh plan from a store snapshot: discovery diff, affected
/// fragments, re-verification, dependency fan-out, retirement, and summary.
pub(super) fn plan_refresh(
    store: &Store,
    inputs: &RefreshInputs,
    options: &RefreshOptions,
) -> Result<RefreshPlan, AppError> {
    let now_secs = unix_now();
    let snapshot_rows = store.list_verified_fragments()?;
    let snapshot_tasks = store.list_tasks(None, None)?;
    let drops = store.list_drops()?;
    let snapshot_meta = store.get_meta()?;
    let tasks_by_id: BTreeMap<String, Task> = snapshot_tasks
        .iter()
        .map(|task| (task.id.clone(), task.clone()))
        .collect();
    let changed_files = &inputs.changed_files;

    // -- Discovery diff: routes/schemas that disappeared --------------------
    let discovered_schema_ids: BTreeSet<&str> = inputs
        .schema_tasks
        .iter()
        .map(|task| task.id.as_str())
        .collect();
    let discovered_route_ids: BTreeSet<&str> = inputs
        .route_tasks
        .iter()
        .map(|task| task.id.as_str())
        .collect();
    let mut removed_ids: BTreeSet<String> = BTreeSet::new();
    for task in &snapshot_tasks {
        let removed = match task.kind {
            TaskKind::Schema => !discovered_schema_ids.contains(task.id.as_str()),
            TaskKind::Route => {
                task.discovery_source.as_deref() != Some(DiscoverySource::AgentRegistered.as_str())
                    && !discovered_route_ids.contains(task.id.as_str())
            }
            TaskKind::Requeue => false,
        };
        if removed {
            removed_ids.insert(task.id.clone());
        }
    }
    let removed_schema_names: BTreeSet<String> = removed_ids
        .iter()
        .filter_map(|id| id.strip_prefix("schema:").map(str::to_owned))
        .collect();

    // -- Changed schema set: discovery spans + stored rows/payloads --------
    let mut schema_files: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for schema in &inputs.schema_tasks {
        let files = schema_files.entry(schema.target_key.clone()).or_default();
        if let Some(raw) = schema.payload_json.as_deref()
            && let Ok(payload) = TaskPayload::from_json(raw)
        {
            files.extend(payload_source_files(&payload));
        }
    }
    for task in &snapshot_tasks {
        if task.kind != TaskKind::Schema {
            continue;
        }
        let files = schema_files.entry(task.target_key.clone()).or_default();
        if let Some(raw) = task.payload_json.as_deref()
            && let Ok(payload) = TaskPayload::from_json(raw)
        {
            files.extend(payload_source_files(&payload));
        }
    }
    for row in &snapshot_rows {
        if row.kind != TaskKind::Schema.as_str() {
            continue;
        }
        let files = schema_files.entry(row.target_key.clone()).or_default();
        files.extend(row_citation_files(row, &drops)?);
    }
    let changed_schema_names: BTreeSet<String> = schema_files
        .iter()
        .filter(|(_, files)| files.iter().any(|file| changed_files.contains(file)))
        .map(|(name, _)| name.clone())
        .collect();
    let removed_schema_ids: BTreeSet<String> = removed_schema_names
        .iter()
        .map(|name| format!("schema:{name}"))
        .collect();
    let changed_schema_ids: BTreeSet<String> = changed_schema_names
        .iter()
        .filter(|name| !removed_schema_names.contains(*name))
        .map(|name| format!("schema:{name}"))
        .filter(|id| tasks_by_id.contains_key(id))
        .collect();
    // Schemas whose discovered shape differs from the stored task payload
    // (renamed field, changed type, added property, ...). Line-only moves do
    // not count: `payload_shape` ignores line numbers so a moved declaration
    // is relocated instead of fanned out.
    let mut shape_changed_schema_ids: BTreeSet<String> = BTreeSet::new();
    for task in &snapshot_tasks {
        if task.kind != TaskKind::Schema {
            continue;
        }
        let (Some(raw), Some(fresh)) = (
            task.payload_json.as_deref(),
            inputs.discovered_payloads.get(&task.id),
        ) else {
            continue;
        };
        let Ok(stored) = TaskPayload::from_json(raw) else {
            continue;
        };
        if payload_shape(&stored) != payload_shape(fresh) {
            shape_changed_schema_ids.insert(task.id.clone());
        }
    }

    // -- Route dependencies on schemas -------------------------------------
    let mut route_dependencies: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for task in &snapshot_tasks {
        if task.kind != TaskKind::Route {
            continue;
        }
        let Some(raw) = task.payload_json.as_deref() else {
            continue;
        };
        let Ok(TaskPayload::Route(payload)) = TaskPayload::from_json(raw) else {
            continue;
        };
        let mut deps = BTreeSet::new();
        for entry in &payload.schema_index {
            if let Some(task_id) = &entry.task_id {
                deps.insert(task_id.clone());
            }
        }
        for name in payload.source_spans.nearby_schema_spans.keys() {
            deps.insert(format!("schema:{name}"));
        }
        for seed in &payload.schema_seeds {
            deps.insert(format!("schema:{seed}"));
        }
        route_dependencies.insert(task.id.clone(), deps);
    }
    // Routes whose fragment citations must be re-checked because a schema
    // they depend on changed on disk (or disappeared). This is deliberately
    // broader than the requeue seeds below: a moved declaration is re-checked
    // and relocated, not requeued.
    let dependency_seeds: BTreeSet<String> = changed_schema_ids
        .iter()
        .chain(removed_schema_ids.iter())
        .cloned()
        .collect();
    let dependency_targets: BTreeMap<String, BTreeSet<String>> = route_dependencies
        .iter()
        .filter(|(route_id, _)| !removed_ids.contains(*route_id))
        .filter_map(|(route_id, deps)| {
            let hit: BTreeSet<String> = deps.intersection(&dependency_seeds).cloned().collect();
            (!hit.is_empty()).then(|| (route_id.clone(), hit))
        })
        .collect();

    // -- Affected tasks and fragments --------------------------------------
    let mut affected_task_ids: BTreeSet<String> = dependency_targets.keys().cloned().collect();
    affected_task_ids.extend(shape_changed_schema_ids.iter().cloned());
    for task in &snapshot_tasks {
        if task.kind == TaskKind::Requeue || removed_ids.contains(&task.id) {
            continue;
        }
        if let Some(raw) = task.payload_json.as_deref()
            && let Ok(payload) = TaskPayload::from_json(raw)
            && payload_source_files(&payload)
                .iter()
                .any(|file| changed_files.contains(file))
        {
            affected_task_ids.insert(task.id.clone());
        }
    }
    let mut skipped_claimed: BTreeSet<String> = BTreeSet::new();
    let mut unaffected_operations = 0usize;
    let mut affected_rows: Vec<VerifiedFragment> = Vec::new();
    for row in &snapshot_rows {
        if removed_ids.contains(&row.task_id) {
            continue;
        }
        let by_dependency = dependency_targets.contains_key(&row.task_id);
        let files = row_citation_files(row, &drops)?;
        let touched = files
            .iter()
            .any(|file| changed_files.contains(file) || !inputs.repo_root.join(file).exists());
        if !by_dependency && !touched {
            unaffected_operations += 1;
            continue;
        }
        affected_task_ids.insert(row.task_id.clone());
        let requeue_id = format!("requeue:{}", row.target_key);
        if task_claim_active(tasks_by_id.get(&row.task_id), now_secs) {
            skipped_claimed.insert(row.task_id.clone());
            continue;
        }
        if task_claim_active(tasks_by_id.get(&requeue_id), now_secs) {
            skipped_claimed.insert(requeue_id);
            continue;
        }
        affected_rows.push(row.clone());
    }
    for id in &affected_task_ids {
        if removed_ids.contains(id) {
            continue;
        }
        if task_claim_active(tasks_by_id.get(id), now_secs) {
            skipped_claimed.insert(id.clone());
        }
    }

    // -- Re-verify only the affected rows (relocation included) ------------
    let schema_index = schema_index_from_verified_fragments(&snapshot_rows);
    let context = ReverifyContext::new(&inputs.repo_root, &affected_rows)?;
    let report = reverify_rows(
        affected_rows,
        &mut |task_id| store.get_task(task_id),
        &context,
        &schema_index,
    )?;
    let mut requeued_ids: BTreeSet<String> =
        report.verify.requeue_task_ids.iter().cloned().collect();
    // A schema whose stored citations went stale is a dependency change even
    // when re-discovery already refreshed its task shape (for example when
    // `discover` ran between the source edit and this refresh): dependent
    // routes must still be requeued.
    let stale_schema_ids: BTreeSet<String> = report
        .verify
        .stale
        .iter()
        .map(|stale| stale.task_id.clone())
        .filter(|id| id.starts_with("schema:"))
        .collect();
    let dependency_requeue_seeds: BTreeSet<String> = removed_schema_ids
        .iter()
        .chain(shape_changed_schema_ids.iter())
        .chain(stale_schema_ids.iter())
        .cloned()
        .collect();
    let dependency_requeue_targets: BTreeMap<String, BTreeSet<String>> = route_dependencies
        .iter()
        .filter(|(route_id, _)| !removed_ids.contains(*route_id))
        .filter_map(|(route_id, deps)| {
            // A pending route has never been drafted; re-discovery already
            // refreshed its payload, so a requeue would be a redundant second
            // pass. Done/claimed/excluded routes still need review.
            let canonical = tasks_by_id.get(route_id)?;
            if canonical.status == TaskStatus::Pending {
                return None;
            }
            let hit: BTreeSet<String> = deps
                .intersection(&dependency_requeue_seeds)
                .cloned()
                .collect();
            (!hit.is_empty()).then(|| (route_id.clone(), hit))
        })
        .collect();

    // -- Dependency fan-out and shape-change requeues ----------------------
    let mut extra_requeues = Vec::new();
    // Canonical tasks that already have a requeue in this run (stale or
    // fan-out), so the shape check does not overwrite a more specific reason.
    let mut requeued_canonical: BTreeSet<String> = report
        .rows
        .iter()
        .filter(|row| !row.stale.is_empty())
        .map(|row| row.row.task_id.clone())
        .collect();
    for (route_id, deps) in &dependency_requeue_targets {
        let Some(canonical) = tasks_by_id.get(route_id) else {
            continue;
        };
        // A leased canonical task is not touched, but the separate requeue row
        // is still enqueued (unless that row itself is leased): the fan-out
        // signal must not be lost just because an agent is mid-draft.
        let requeue_id = format!("requeue:{}", canonical.target_key);
        if requeued_ids.contains(&requeue_id) {
            continue;
        }
        if task_claim_active(tasks_by_id.get(&requeue_id), now_secs) {
            skipped_claimed.insert(requeue_id);
            continue;
        }
        let task = build_refresh_requeue_task(
            canonical,
            REASON_DEPENDENCY_CHANGED,
            deps.iter().next().map(String::as_str),
        )?;
        requeued_ids.insert(requeue_id);
        requeued_canonical.insert(canonical.id.clone());
        extra_requeues.push(task);
    }
    for id in &affected_task_ids {
        if removed_ids.contains(id) || requeued_canonical.contains(id) {
            continue;
        }
        let Some(canonical) = tasks_by_id.get(id) else {
            continue;
        };
        if canonical.status == TaskStatus::Pending {
            continue;
        }
        let (Some(raw), Some(fresh)) = (
            canonical.payload_json.as_deref(),
            inputs.discovered_payloads.get(id),
        ) else {
            continue;
        };
        let Ok(stored) = TaskPayload::from_json(raw) else {
            continue;
        };
        if payload_shape(&stored) == payload_shape(fresh) {
            continue;
        }
        let requeue_id = format!("requeue:{}", canonical.target_key);
        if requeued_ids.contains(&requeue_id) {
            continue;
        }
        if task_claim_active(tasks_by_id.get(&requeue_id), now_secs) {
            skipped_claimed.insert(requeue_id);
            continue;
        }
        // The new draft has to follow the source as it is now.
        let mut current = canonical.clone();
        current.payload_json = Some(fresh.to_json()?);
        let task = build_refresh_requeue_task(&current, REASON_SOURCE_CHANGED, None)?;
        requeued_ids.insert(requeue_id);
        extra_requeues.push(task);
    }

    // -- Retire removed routes/schemas -------------------------------------
    let mut retired = Vec::new();
    // Requeue rows left behind by an already-retired target (for example an
    // in-flight requeue that was claimed after the first refresh). They are
    // excluded even when the canonical task needs no further retirement work.
    let mut requeue_cleanup: BTreeSet<String> = BTreeSet::new();
    for id in &removed_ids {
        let task = tasks_by_id[id].clone();
        let requeue_id = format!("requeue:{}", task.target_key);
        if task_claim_active(Some(&task), now_secs) {
            skipped_claimed.insert(id.clone());
            if tasks_by_id.contains_key(&requeue_id) {
                skipped_claimed.insert(requeue_id);
            }
            continue;
        }
        let requeue_task_id = match tasks_by_id.get(&requeue_id) {
            Some(requeue) if task_claim_active(Some(requeue), now_secs) => {
                skipped_claimed.insert(requeue_id);
                None
            }
            Some(requeue) => Some(requeue.id.clone()),
            None => None,
        };
        if let Some(requeue_id) = &requeue_task_id {
            requeue_cleanup.insert(requeue_id.clone());
        }
        let row = snapshot_rows.iter().find(|row| row.task_id == *id);
        let already_retired = task.status == TaskStatus::Excluded
            && task_excluded_reason(&task).as_deref() == Some(REASON_REMOVED_SINCE)
            && row.is_none();
        if already_retired {
            continue;
        }
        let retired_elements = match row {
            Some(row) => {
                serde_json::from_str::<FragmentEvidence>(&row.evidence_json)
                    .map_err(|err| AppError::InvalidStoredFragment {
                        task_id: row.task_id.clone(),
                        reason: format!("evidence_json: {err}"),
                    })?
                    .kept
            }
            None => Vec::new(),
        };
        retired.push(RetiredTask {
            task,
            retired_elements,
            requeue_task_id,
        });
    }

    // -- New/resurrected tasks ---------------------------------------------
    let mut enqueued_ids: BTreeSet<String> = BTreeSet::new();
    for task in inputs.schema_tasks.iter().chain(inputs.route_tasks.iter()) {
        match tasks_by_id.get(&task.id) {
            None => {
                enqueued_ids.insert(task.id.clone());
            }
            Some(existing) => {
                let reason = task_excluded_reason(existing);
                let resurrect = existing.status == TaskStatus::Excluded
                    && (reason.as_deref() == Some(REASON_REMOVED_SINCE)
                        || (task.kind == TaskKind::Schema
                            && task.status == TaskStatus::Pending
                            && reason.as_deref() == Some(REASON_UNREACHABLE_SCHEMA)));
                if resurrect && task.status == TaskStatus::Pending {
                    enqueued_ids.insert(task.id.clone());
                }
            }
        }
    }

    // -- Summary -----------------------------------------------------------
    let discovered_targets: BTreeMap<&str, &str> = inputs
        .schema_tasks
        .iter()
        .chain(inputs.route_tasks.iter())
        .map(|task| (task.id.as_str(), task.target_key.as_str()))
        .collect();
    let is_new_or_resurrected = |id: &String| match tasks_by_id.get(id) {
        None => true,
        Some(task) => task_excluded_reason(task).as_deref() == Some(REASON_REMOVED_SINCE),
    };
    let new_routes = enqueued_ids
        .iter()
        .filter(|id| id.starts_with("route:") && is_new_or_resurrected(id))
        .filter_map(|id| {
            discovered_targets
                .get(id.as_str())
                .map(|key| (*key).to_owned())
        })
        .collect();
    let new_schemas = enqueued_ids
        .iter()
        .filter(|id| id.starts_with("schema:") && is_new_or_resurrected(id))
        .filter_map(|id| {
            discovered_targets
                .get(id.as_str())
                .map(|key| (*key).to_owned())
        })
        .collect();
    let removed_routes = retired
        .iter()
        .filter(|retired| retired.task.kind == TaskKind::Route)
        .map(|retired| retired.task.target_key.clone())
        .collect();
    let removed_schemas: Vec<String> = retired
        .iter()
        .filter(|retired| retired.task.kind == TaskKind::Schema)
        .map(|retired| retired.task.target_key.clone())
        .collect();
    let changed_schemas: Vec<String> = changed_schema_names
        .iter()
        .filter(|name| {
            tasks_by_id.contains_key(&format!("schema:{name}"))
                && !removed_schema_names.contains(*name)
        })
        .cloned()
        .collect();
    let invalidated_citations = report.verify.stale.len();
    let relocated_citations: usize = report.rows.iter().map(|row| row.relocated).sum();
    let repinned = options.repin
        && !options.dry_run
        && inputs.pinned_commit != inputs.head
        && skipped_claimed.is_empty();
    let meta_after = if repinned {
        Some(meta_with_repinned_commit(
            &inputs.repo_root,
            snapshot_meta.as_ref(),
            &inputs.head,
        )?)
    } else {
        None
    };
    let summary = RefreshSummary {
        since: inputs.since.clone(),
        since_commit: inputs.since_commit.clone(),
        head: inputs.head.clone(),
        pinned_commit: inputs.pinned_commit.clone(),
        repinned,
        dry_run: options.dry_run,
        changed_files: changed_files.iter().cloned().collect(),
        new_routes,
        removed_routes,
        new_schemas,
        removed_schemas,
        changed_schemas,
        invalidated_citations,
        relocated_citations,
        unaffected_operations,
        tasks_requeued: requeued_ids.iter().cloned().collect(),
        tasks_enqueued: enqueued_ids.iter().cloned().collect(),
        tasks_removed: retired
            .iter()
            .map(|retired| retired.task.id.clone())
            .collect(),
        tasks_skipped_claimed: skipped_claimed.iter().cloned().collect(),
        stale_elements: report.verify.stale.clone(),
    };

    let mut touched_task_ids = enqueued_ids;
    touched_task_ids.extend(requeued_ids);
    touched_task_ids.extend(requeue_cleanup.iter().cloned());
    touched_task_ids.extend(inputs.schema_tasks.iter().map(|task| task.id.clone()));
    touched_task_ids.extend(inputs.route_tasks.iter().map(|task| task.id.clone()));
    touched_task_ids.extend(inputs.exclusion_tasks.iter().map(|task| task.id.clone()));
    for retired in &retired {
        touched_task_ids.insert(retired.task.id.clone());
        if let Some(requeue_id) = &retired.requeue_task_id {
            touched_task_ids.insert(requeue_id.clone());
        }
    }
    Ok(RefreshPlan {
        snapshot_rows,
        snapshot_meta,
        snapshot_tasks: tasks_by_id,
        touched_task_ids,
        report,
        extra_requeues,
        retired,
        requeue_cleanup,
        meta_after,
        summary,
    })
}

/// Metadata row after `--repin`: preserve every other field, or create the row
/// on a workspace that never ran `init`.
fn meta_with_repinned_commit(
    repo_root: &Path,
    previous: Option<&Meta>,
    commit: &str,
) -> Result<Meta, AppError> {
    let now = format_timestamp(unix_now());
    match previous {
        Some(meta) => Ok(Meta {
            git_commit: commit.to_owned(),
            ..meta.clone()
        }),
        None => {
            let registry = AdapterRegistry::with_builtin_adapters();
            let detected = registry.detect_all(repo_root);
            Ok(Meta {
                repo_path: repo_root.to_string_lossy().into_owned(),
                git_commit: commit.to_owned(),
                adapters_json: serde_json::to_string(&detected)?,
                created_at: now,
                spec_title: None,
                spec_version: None,
                servers_json: None,
                emitted_outputs_json: None,
                examples_mode: None,
            })
        }
    }
}

/// Apply one refresh plan inside the caller's `IMMEDIATE` transaction.
///
/// Revalidates the fragment-row, touched-task, and `meta` snapshots, then
/// applies re-verification mutations, fan-out requeues, discovery
/// reconciliation, retirement, and the optional re-pin. Database-only: no
/// git, adapter, or source-file work happens under the write lock.
pub(super) fn apply_refresh_plan_tx(
    tx: &mut StoreTx<'_>,
    inputs: &RefreshInputs,
    plan: &RefreshPlan,
    timestamp: &str,
) -> Result<ApplyAssemblyOutcome, StoreError> {
    if tx.get_meta()? != plan.snapshot_meta
        || !assembly_rows_unchanged(&plan.snapshot_rows, &tx.list_verified_fragments()?)
    {
        return Ok(ApplyAssemblyOutcome::Conflict);
    }
    for id in &plan.touched_task_ids {
        if tx.get_task(id)? != plan.snapshot_tasks.get(id).cloned() {
            return Ok(ApplyAssemblyOutcome::Conflict);
        }
    }

    // Re-verification: row updates, drops, and stale requeues.
    apply_verification_mutations_tx(tx, &plan.report.rows, timestamp)?;
    for task in &plan.extra_requeues {
        tx.enqueue_requeue_task(task)?;
    }

    // Discovery reconciliation (same status transitions as `discover`),
    // plus resurrection of rows retired by an earlier refresh. Tasks under an
    // active lease are left completely untouched (status, lease, payload).
    for task in inputs.schema_tasks.iter().chain(inputs.route_tasks.iter()) {
        if plan
            .summary
            .tasks_skipped_claimed
            .iter()
            .any(|skipped| skipped == &task.id)
        {
            continue;
        }
        if let Some(existing) = tx.get_task(&task.id)? {
            if task.kind == TaskKind::Schema {
                if task.status == TaskStatus::Excluded {
                    if matches!(existing.status, TaskStatus::Pending | TaskStatus::Excluded) {
                        tx.set_task_status(&task.id, TaskStatus::Excluded)?;
                    } else if let Some(cleared) = inputs.cleared_parked_payloads.get(&task.id) {
                        tx.enqueue_task(cleared)?;
                        continue;
                    }
                } else if existing.status == TaskStatus::Excluded {
                    let reason = task_excluded_reason(&existing);
                    if reason.as_deref() == Some(REASON_UNREACHABLE_SCHEMA)
                        || reason.as_deref() == Some(REASON_REMOVED_SINCE)
                    {
                        tx.set_task_status(&task.id, TaskStatus::Pending)?;
                    }
                }
            } else if existing.status == TaskStatus::Excluded
                && task_excluded_reason(&existing).as_deref() == Some(REASON_REMOVED_SINCE)
            {
                tx.set_task_status(&task.id, TaskStatus::Pending)?;
            }
        }
        tx.enqueue_task(task)?;
    }
    for task in &inputs.exclusion_tasks {
        if plan
            .summary
            .tasks_skipped_claimed
            .iter()
            .any(|skipped| skipped == &task.id)
        {
            continue;
        }
        tx.enqueue_task(task)?;
    }

    // Retirement: audit each kept element in `drops`, delete the fragment so
    // it cannot reach the spec, and record the reason on the canonical task.
    for retired in &plan.retired {
        for element in &retired.retired_elements {
            let citation_json = match &element.citation {
                Some(citation) => citation_to_json_string(citation),
                None => "null".to_owned(),
            };
            tx.append_drop(&DropRecord::new(
                retired.task.id.clone(),
                element.element_kind.clone(),
                element.pointer.clone(),
                REASON_REMOVED_SINCE,
                citation_json,
                timestamp.to_owned(),
            ))?;
        }
        tx.delete_verified_fragment(&retired.task.id)?;
        tx.set_task_status(&retired.task.id, TaskStatus::Excluded)?;
        let mut updated = retired.task.clone();
        updated.status = TaskStatus::Excluded;
        updated.claim_id = None;
        updated.claimed_at = None;
        if let Some(raw) = updated.payload_json.as_deref()
            && let Ok(mut payload) = TaskPayload::from_json(raw)
        {
            match &mut payload {
                TaskPayload::Schema(schema) => {
                    schema.excluded_reason = Some(REASON_REMOVED_SINCE.to_owned());
                }
                TaskPayload::Route(route) => {
                    route.excluded_reason = Some(REASON_REMOVED_SINCE.to_owned());
                }
                TaskPayload::Requeue(_) => {}
            }
            updated.payload_json = Some(
                payload
                    .to_json()
                    .map_err(|err| StoreError::InvalidValue(err.to_string()))?,
            );
        }
        tx.enqueue_task(&updated)?;
        if let Some(requeue_id) = &retired.requeue_task_id {
            tx.set_task_status(requeue_id, TaskStatus::Excluded)?;
        }
    }
    for requeue_id in &plan.requeue_cleanup {
        tx.set_task_status(requeue_id, TaskStatus::Excluded)?;
    }

    if let Some(meta) = &plan.meta_after {
        tx.set_meta(meta)?;
    }
    Ok(ApplyAssemblyOutcome::Applied)
}
