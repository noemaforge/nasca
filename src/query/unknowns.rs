use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::app::{App, AppError};
use crate::completeness::{CompletenessRow, CompletenessStatus, CompletenessTally};
use crate::core::evidence::ElementKind;
use crate::explain::{
    DropExplanation, ElementExplanation, ExplainInputs, ExplainQuery, FindingExplanation,
    TaskSummary, explain,
};
use crate::io::pointer::schema_pointer;
use crate::io::store::{TaskKind, TaskStatus};

use super::common::*;

/// Filters for [`unknowns`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnknownsQuery {
    /// Exact capability name (case-insensitive), for example `security`.
    pub capability: Option<String>,
    /// Subject substring (case-insensitive), for example `route:GET`.
    pub subject: Option<String>,
    /// Maximum rows returned.
    pub limit: usize,
    /// Rows to skip before the returned page.
    pub offset: usize,
}

/// Unknown completeness rows grouped by capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownGroup {
    /// Capability name.
    pub capability: String,
    /// Unknown rows in the group.
    pub count: usize,
    /// Rows per reason.
    pub by_reason: BTreeMap<String, usize>,
}

/// One parked (excluded) schema task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkedSchema {
    /// Schema task id.
    pub task_id: String,
    /// Schema name.
    pub schema: String,
    /// Lifecycle status (`excluded` today).
    pub status: String,
    /// Recorded parking/exclusion reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Canonical schema pointer.
    pub pointer: String,
}

/// One unresolved route exclusion (for example a dynamic mount).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedMount {
    /// Exclusion task id (`exclude:...`).
    pub task_id: String,
    /// Route target key.
    pub target_key: String,
    /// Lifecycle status.
    pub status: String,
    /// Stable exclusion reason.
    pub reason: String,
}

/// Bounded result of [`unknowns`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownsResult {
    /// Unknown completeness rows for this page, grouped by capability order.
    pub rows: Vec<CompletenessRow>,
    /// Unknown rows grouped by capability (over every filtered row).
    pub groups: Vec<UnknownGroup>,
    /// Total filtered unknown rows.
    pub total_rows: usize,
    /// Rows returned.
    pub returned_rows: usize,
    /// Rows skipped.
    pub offset: usize,
    /// Whether rows were truncated.
    pub truncated: bool,
    /// Overall completeness tally (all statuses).
    pub totals: CompletenessTally,
    /// Parked schema tasks (bounded).
    pub parked_schemas: Vec<ParkedSchema>,
    /// Total parked schema tasks.
    pub parked_schemas_total: usize,
    /// Unresolved route exclusions (bounded).
    pub unresolved_mounts: Vec<UnresolvedMount>,
    /// Total unresolved route exclusions.
    pub unresolved_mounts_total: usize,
    /// Route task ids whose handler schema seeds could not be analyzed
    /// (bounded).
    pub seed_unknown_routes: Vec<String>,
    /// Total seed-unknown route tasks.
    pub seed_unknown_routes_total: usize,
}

/// List what stored state still cannot determine.
pub fn unknowns(app: &App, query: &UnknownsQuery) -> Result<UnknownsResult, AppError> {
    let inputs = load_inputs(app)?;
    Ok(unknowns_in(query, &inputs.inputs()))
}

/// Pure [`unknowns`] over loaded rows.
#[must_use]
pub fn unknowns_in(query: &UnknownsQuery, inputs: &QueryInputs<'_>) -> UnknownsResult {
    let limit = query.limit.max(1);
    let mut rows: Vec<CompletenessRow> = inputs
        .completeness
        .rows
        .iter()
        .filter(|row| row.status == CompletenessStatus::Unknown)
        .filter(|row| {
            query
                .capability
                .as_deref()
                .map(|capability| row.capability.eq_ignore_ascii_case(capability.trim()))
                .unwrap_or(true)
        })
        .filter(|row| {
            query
                .subject
                .as_deref()
                .map(|subject| contains_text(&row.subject, subject))
                .unwrap_or(true)
        })
        .cloned()
        .collect();
    rows.sort_by(|left, right| {
        left.capability
            .cmp(&right.capability)
            .then_with(|| left.subject.cmp(&right.subject))
            .then_with(|| left.reason.cmp(&right.reason))
    });

    let mut group_map: BTreeMap<String, UnknownGroup> = BTreeMap::new();
    for row in &rows {
        let group = group_map
            .entry(row.capability.clone())
            .or_insert_with(|| UnknownGroup {
                capability: row.capability.clone(),
                count: 0,
                by_reason: BTreeMap::new(),
            });
        group.count += 1;
        if let Some(reason) = row.reason.as_deref() {
            *group.by_reason.entry(reason.to_owned()).or_default() += 1;
        }
    }
    let groups: Vec<UnknownGroup> = group_map.into_values().collect();

    let total_rows = rows.len();
    let offset = query.offset.min(total_rows);
    let page: Vec<CompletenessRow> = rows.into_iter().skip(offset).collect();
    let (rows, truncated) = take_bounded(page, limit);
    let rows_len = rows.len();

    let mut parked_schemas: Vec<ParkedSchema> = inputs
        .tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Schema && task.status == TaskStatus::Excluded)
        .map(|task| {
            let payload = schema_payload(task);
            ParkedSchema {
                task_id: task.id.clone(),
                schema: task.target_key.clone(),
                status: task.status.as_str().to_owned(),
                reason: payload
                    .as_ref()
                    .and_then(|payload| payload.excluded_reason.clone()),
                pointer: schema_pointer(&task.target_key),
            }
        })
        .collect();
    parked_schemas.sort_by(|left, right| left.task_id.cmp(&right.task_id));
    let parked_schemas_total = parked_schemas.len();
    let (parked_schemas, parked_truncated) = take_bounded(parked_schemas, limit);

    let mut unresolved_mounts: Vec<UnresolvedMount> = inputs
        .tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Requeue && task.id.starts_with("exclude:"))
        .filter_map(|task| {
            let reason = requeue_payload(task)?.reason;
            let unresolved = reason.contains("mount") || reason.contains("unresolved");
            unresolved.then(|| UnresolvedMount {
                task_id: task.id.clone(),
                target_key: task.target_key.clone(),
                status: task.status.as_str().to_owned(),
                reason,
            })
        })
        .collect();
    unresolved_mounts.sort_by(|left, right| left.task_id.cmp(&right.task_id));
    let unresolved_mounts_total = unresolved_mounts.len();
    let (unresolved_mounts, mounts_truncated) = take_bounded(unresolved_mounts, limit);

    let mut seed_unknown_routes: Vec<String> = inputs
        .tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Route)
        .filter(|task| {
            route_payload(task).and_then(|payload| payload.schema_seed_unknown) == Some(true)
        })
        .map(|task| task.id.clone())
        .collect();
    seed_unknown_routes.sort();
    let seed_unknown_routes_total = seed_unknown_routes.len();
    let (seed_unknown_routes, seeds_truncated) = take_bounded(seed_unknown_routes, limit);

    UnknownsResult {
        rows,
        groups,
        total_rows,
        returned_rows: rows_len,
        offset,
        truncated: truncated || parked_truncated || mounts_truncated || seeds_truncated,
        totals: inputs.completeness.totals.clone(),
        parked_schemas,
        parked_schemas_total,
        unresolved_mounts,
        unresolved_mounts_total,
        seed_unknown_routes,
        seed_unknown_routes_total,
    }
}

// ---------------------------------------------------------------------------
// evidence
// ---------------------------------------------------------------------------

/// One evidence query for a pointer, task, schema, route key, or drop target.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvidenceQuery {
    /// Target spelling accepted by [`crate::explain`].
    pub target: String,
    /// Optional element-kind filter.
    pub element_kind: Option<ElementKind>,
    /// Maximum items returned per section.
    pub limit: usize,
    /// Items to skip in every section before the returned page.
    pub offset: usize,
}

/// Bounded result of [`evidence`]: the explain answer restricted to the
/// evidence, drops, and findings sections.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceResult {
    /// Target as queried (trimmed).
    pub target: String,
    /// Whether any stored row matched the target.
    pub resolved: bool,
    /// Owning task summary, when a task matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskSummary>,
    /// Kept evidence entries with grade, citation, stage, and observed runs.
    pub evidence: Vec<ElementExplanation>,
    /// Rejected elements.
    pub drops: Vec<DropExplanation>,
    /// Semantic/type findings.
    pub findings: Vec<FindingExplanation>,
    /// First matching completeness row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completeness: Option<CompletenessRow>,
    /// Total evidence entries before truncation.
    pub total_evidence: usize,
    /// Total drops before truncation.
    pub total_drops: usize,
    /// Total findings before truncation.
    pub total_findings: usize,
    /// Whether any section was truncated.
    pub truncated: bool,
    /// Resolution, staleness, and next-step notes.
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Read stored evidence for one pointer, task, schema, route, or drop.
pub fn evidence(app: &App, query: &EvidenceQuery) -> Result<EvidenceResult, AppError> {
    let inputs = load_inputs(app)?;
    let stored = inputs.inputs();
    let mut explain_query = ExplainQuery::new(query.target.clone());
    if let Some(kind) = query.element_kind {
        explain_query = explain_query.with_element_kind(kind);
    }
    let explanation = explain(
        &explain_query,
        &ExplainInputs {
            tasks: stored.tasks,
            drops: stored.drops,
            fragments: stored.fragments,
            probe_runs: stored.probe_runs,
            completeness: stored.completeness,
            meta: stored.meta,
        },
    );
    let limit = query.limit.max(1);
    let total_evidence = explanation.evidence.len();
    let total_drops = explanation.drops.len();
    let total_findings = explanation.findings.len();
    let (evidence, a) = take_page(explanation.evidence, query.offset, limit);
    let (drops, b) = take_page(explanation.drops, query.offset, limit);
    let (findings, c) = take_page(explanation.findings, query.offset, limit);
    Ok(EvidenceResult {
        target: explanation.target,
        resolved: explanation.resolved,
        task: explanation.task,
        evidence,
        drops,
        findings,
        completeness: explanation.completeness,
        total_evidence,
        total_drops,
        total_findings,
        truncated: a || b || c,
        notes: explanation.notes,
    })
}
