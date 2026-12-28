use super::assemble::FragmentEvidence;
use super::assemble_plan::RouteParameterRemap;
use super::dependencies::validate_stored_fragment_identity;
use super::error::AppError;
use super::payload_types::RequeuePayload;
use super::prune::prune_fragment_to_kept;
use super::task_builders::TaskPayload;
use std::collections::{BTreeMap, BTreeSet};

use crate::core::evidence::Evidence;
use crate::core::fragment::{DraftFragment, RouteFragment, SchemaFragment};
use crate::io::pointer::route_fragment_pointer;
use crate::io::probe_runner::{
    EvidenceUpdate, ExistingEvidence, ProbePlan, ProbeRequeue, ProbeRunError,
};
use crate::io::store::{StoreError, StoreTx, Task, TaskKind, VerifiedFragment};

pub(super) fn parse_exact_status_code(status: &str) -> Option<u16> {
    if status.len() != 3 || !status.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    status
        .parse::<u16>()
        .ok()
        .filter(|code| (100..=599).contains(code))
}

pub(super) fn parse_evidence(value: &str) -> Option<Evidence> {
    match value {
        "inferred" => Some(Evidence::Inferred),
        "cited" => Some(Evidence::Cited),
        "static" => Some(Evidence::Static),
        _ => value
            .strip_prefix("observed:")
            .and_then(|count| count.parse::<u32>().ok())
            .map(Evidence::Observed),
    }
}

/// Build a sanitized summary for a probe run that failed before any HTTP
/// request (for example a missing `[auth]` environment variable). Never
/// includes expanded auth values or response data.
pub(super) fn probe_failure_summary_json(
    plan: &ProbePlan,
    error: &ProbeRunError,
) -> Result<String, AppError> {
    let value = serde_json::json!({
        "base_url": plan.base_url(),
        "auth_configured": plan.auth().is_some(),
        "steps": [],
        "all_statuses_matched": false,
        "has_errors": true,
        "error": error,
    });
    Ok(serde_json::to_string(&value)?)
}

/// Pruned, parseable fragment state used by a probe run.
pub(super) struct ProbeFixture {
    pub(super) routes: Vec<(String, RouteFragment)>,
    pub(super) schemas: BTreeMap<String, SchemaFragment>,
    pub(super) existing: ExistingEvidence,
}

/// Load, validate, and prune stored verified fragments for probing.
///
/// Every stored row is parsed and validated exactly like assembly does,
/// pruned to its kept pointer set (compacting route parameters with the same
/// remap), and its kept evidence grades populate [`ExistingEvidence`].
/// Dropped elements are excluded from the pruned drafts so reconciliation
/// cannot upgrade them.
pub(super) fn build_probe_fixture(
    fragments: &[VerifiedFragment],
) -> Result<ProbeFixture, AppError> {
    let mut routes = Vec::new();
    let mut schemas = BTreeMap::new();
    let mut existing = ExistingEvidence::new();
    for row in fragments {
        let fragment: DraftFragment = serde_json::from_str(&row.fragment_json).map_err(|err| {
            AppError::InvalidStoredFragment {
                task_id: row.task_id.clone(),
                reason: format!("fragment_json: {err}"),
            }
        })?;
        let stored: FragmentEvidence = serde_json::from_str(&row.evidence_json).map_err(|err| {
            AppError::InvalidStoredFragment {
                task_id: row.task_id.clone(),
                reason: format!("evidence_json: {err}"),
            }
        })?;
        validate_stored_fragment_identity(row, &fragment, &stored)?;
        let original_kept: BTreeSet<String> = stored
            .kept
            .iter()
            .map(|kept| kept.pointer.clone())
            .collect();
        let (route_base, parameter_remap) = match &fragment {
            DraftFragment::Route(route) => (
                Some(route_fragment_pointer(route)),
                RouteParameterRemap::from_kept(route, &original_kept),
            ),
            DraftFragment::Schema(_) => (None, RouteParameterRemap::default()),
        };
        for kept in &stored.kept {
            let grade =
                parse_evidence(&kept.evidence).ok_or_else(|| AppError::InvalidStoredFragment {
                    task_id: row.task_id.clone(),
                    reason: format!("unknown evidence spelling {:?}", kept.evidence),
                })?;
            // Key existing evidence in the pruned/compacted pointer space used
            // by the fixture, matching the same route-parameter remap as the
            // pruned draft and kept-pointer set.
            let pointer = match &route_base {
                Some(base) => parameter_remap.remap_pointer(base, &kept.pointer),
                None => kept.pointer.clone(),
            };
            existing.insert(pointer, grade);
        }
        let kept_for_prune: BTreeSet<String> = match &route_base {
            Some(base) => original_kept
                .iter()
                .map(|pointer| parameter_remap.remap_pointer(base, pointer))
                .collect(),
            None => original_kept,
        };
        if let Some(pruned) = prune_fragment_to_kept(&fragment, &kept_for_prune, &parameter_remap) {
            match pruned {
                DraftFragment::Schema(schema) => {
                    schemas.insert(schema.name.clone(), schema);
                }
                DraftFragment::Route(route) => {
                    routes.push((row.task_id.clone(), *route));
                }
            }
        }
    }
    Ok(ProbeFixture {
        routes,
        schemas,
        existing,
    })
}

/// Apply one evidence update to a stored kept-record list.
///
/// Updates only the matching pointer's evidence grade; citation, element
/// kind, and record ordering are preserved. Returns `false` when the pointer
/// is absent (never appends a new pointer).
#[cfg(test)]
pub(super) fn apply_evidence_update(
    evidence: &mut FragmentEvidence,
    update: &EvidenceUpdate,
) -> bool {
    apply_evidence_update_at(evidence, &update.pointer, update)
}

fn apply_evidence_update_at(
    evidence: &mut FragmentEvidence,
    pointer: &str,
    update: &EvidenceUpdate,
) -> bool {
    let Some(record) = evidence
        .kept
        .iter_mut()
        .find(|record| record.pointer == pointer)
    else {
        return false;
    };
    record.evidence = update.evidence.clone();
    true
}

/// Apply reconciliation evidence updates inside a transaction.
///
/// Groups updates by owning task id so each touched fragment row is read,
/// updated once, and written back with the transaction. Missing fragment rows
/// and pointers absent from that row's kept records are skipped and counted.
pub(super) fn apply_probe_updates_tx(
    tx: &mut StoreTx<'_>,
    updates: &[EvidenceUpdate],
    timestamp: &str,
) -> Result<(usize, usize), StoreError> {
    let mut grouped: BTreeMap<&str, Vec<&EvidenceUpdate>> = BTreeMap::new();
    for update in updates {
        grouped
            .entry(update.task_id.as_str())
            .or_default()
            .push(update);
    }
    let mut applied = 0usize;
    let mut skipped = 0usize;
    for (task_id, group) in grouped {
        let Some(mut row) = tx.get_verified_fragment(task_id)? else {
            skipped += group.len();
            continue;
        };
        let mut evidence: FragmentEvidence =
            serde_json::from_str(&row.evidence_json).map_err(|err| {
                StoreError::InvalidValue(format!(
                    "invalid stored fragment evidence_json for task {task_id:?}: {err}"
                ))
            })?;
        let fragment: DraftFragment = serde_json::from_str(&row.fragment_json).map_err(|err| {
            StoreError::InvalidValue(format!(
                "invalid stored fragment_json for task {task_id:?}: {err}"
            ))
        })?;
        let original_kept: BTreeSet<String> = evidence
            .kept
            .iter()
            .map(|record| record.pointer.clone())
            .collect();
        let inverse_remap = match &fragment {
            DraftFragment::Route(route) => Some((
                route_fragment_pointer(route),
                RouteParameterRemap::from_kept(route, &original_kept),
            )),
            DraftFragment::Schema(_) => None,
        };
        let mut changed = false;
        for update in group {
            // Probe updates are addressed in the pruned/compacted fixture
            // pointer space; map route-parameter pointers back to the stored
            // draft's original parameter index before matching the kept row.
            let pointer = match &inverse_remap {
                Some((base, remap)) => remap.unmap_pointer(base, &update.pointer),
                None => update.pointer.clone(),
            };
            if apply_evidence_update_at(&mut evidence, &pointer, update) {
                applied += 1;
                changed = true;
            } else {
                skipped += 1;
            }
        }
        if changed {
            row.evidence_json = serde_json::to_string(&evidence).map_err(|err| {
                StoreError::InvalidValue(format!(
                    "failed to serialize evidence_json for task {task_id:?}: {err}"
                ))
            })?;
            row.updated_at = timestamp.to_owned();
            tx.upsert_verified_fragment(&row)?;
        }
    }
    Ok((applied, skipped))
}

/// Enqueue one pending requeue task per unique `requeue:<target_key>` inside
/// a transaction.
///
/// Later mismatches for the same target are folded into the first witness's
/// payload (deterministic first-wins merge). Terminal (`done`/`excluded`)
/// requeue rows are reopened to `pending` with their lease cleared, while an
/// existing pending or claimed row keeps its status and lease. When the owning
/// canonical task row is resolvable its discovery source, transport, source
/// spans, schema index, and (for schema tasks) `source_kind` are copied into
/// the requeue payload/row.
pub(super) fn enqueue_probe_requeues_tx(
    tx: &mut StoreTx<'_>,
    requeues: &[ProbeRequeue],
) -> Result<usize, StoreError> {
    let mut seen = BTreeSet::new();
    let mut enqueued = 0usize;
    for requeue in requeues {
        let task_id = requeue.requeue_task_id();
        if !seen.insert(task_id.clone()) {
            continue;
        }
        let mut payload = RequeuePayload::from_probe_requeue(requeue);
        let mut discovery_source = None;
        let mut transport = None;
        if let Some(canonical) = tx.get_task(&requeue.task_id)? {
            discovery_source = canonical.discovery_source.clone();
            transport = canonical.transport.clone();
            if let Some(raw) = canonical.payload_json.as_deref()
                && let Ok(parsed) = TaskPayload::from_json(raw)
            {
                if let TaskPayload::Schema(schema) = &parsed {
                    payload = payload.with_source_kind(schema.source_kind);
                }
                payload.source_spans = parsed.source_spans().clone();
                payload.schema_index = parsed.schema_index().to_vec();
            }
        }
        let payload_json = TaskPayload::Requeue(payload.clone())
            .to_json()
            .map_err(|err| StoreError::InvalidValue(err.to_string()))?;
        let mut task = Task::pending(task_id, TaskKind::Requeue, payload.target_key.clone());
        task.transport = transport;
        task.discovery_source = discovery_source;
        task.payload_json = Some(payload_json);
        tx.enqueue_requeue_task(&task)?;
        enqueued += 1;
    }
    Ok(enqueued)
}
