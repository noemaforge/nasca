use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::app::{App, AppError, FragmentEvidence};
use crate::core::fragment::DraftFragment;
use crate::explain::{ElementExplanation, is_observed, matching_probe_runs, source_stage};
use crate::io::pointer::flatten_route_fragment;
use crate::io::store::{Task, TaskKind, VerifiedFragment};

use super::common::*;

/// Input for [`citations`]: a repo-relative file and optional inclusive line
/// range.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CitationsQuery {
    /// Repo-relative file path (exact file or directory prefix).
    pub file: String,
    /// Optional inclusive line range.
    pub line_start: Option<u32>,
    /// Optional inclusive line range end.
    pub line_end: Option<u32>,
    /// Maximum evidence elements returned.
    pub limit: usize,
    /// Evidence elements skipped before the returned page.
    pub offset: usize,
}

/// Bounded result of [`citations`]: the inverse of [`evidence`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationsResult {
    /// Queried file path as supplied.
    pub file: String,
    /// Inclusive line range start, when queried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_start: Option<u32>,
    /// Inclusive line range end, when queried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    /// Kept evidence elements citing the file/range, with the same fields as
    /// `nasca_evidence` entries.
    pub matches: Vec<ElementExplanation>,
    /// Total matches before paging.
    pub total: usize,
    /// Matches returned.
    pub returned: usize,
    /// Matches skipped.
    pub offset: usize,
    /// Whether `total > offset + returned`.
    pub truncated: bool,
}

/// Find every kept evidence element citing a file and optional line range
/// (read-only; inverse of [`evidence`]).
pub fn citations(app: &App, query: &CitationsQuery) -> Result<CitationsResult, AppError> {
    let inputs = load_inputs(app)?;
    Ok(citations_in(query, &inputs.inputs()))
}

fn task_route_identities(
    task_id: &str,
    tasks_by_id: &BTreeMap<&str, &Task>,
    schema_identities: &BTreeMap<String, Vec<(String, String)>>,
    depth: usize,
) -> Vec<(String, String)> {
    if depth > 4 {
        return Vec::new();
    }
    let Some(task) = tasks_by_id.get(task_id) else {
        return Vec::new();
    };
    match task.kind {
        TaskKind::Route => task
            .target_key
            .split_once(' ')
            .map(|(method, path)| vec![(method.to_uppercase(), path.to_owned())])
            .unwrap_or_default(),
        TaskKind::Schema => schema_identities
            .get(&task.target_key)
            .cloned()
            .unwrap_or_default(),
        TaskKind::Requeue => requeue_payload(task)
            .and_then(|payload| payload.canonical_task_id)
            .map(|canonical| {
                task_route_identities(&canonical, tasks_by_id, schema_identities, depth + 1)
            })
            .unwrap_or_default(),
    }
}

/// Pure [`citations`] over loaded rows.
#[must_use]
pub fn citations_in(query: &CitationsQuery, inputs: &QueryInputs<'_>) -> CitationsResult {
    let range = match (query.line_start, query.line_end) {
        (Some(start), Some(end)) => Some((start, end)),
        (Some(line), None) | (None, Some(line)) => Some((line, line)),
        (None, None) => None,
    };
    let pin = inputs
        .meta
        .map(|meta| meta.git_commit.as_str())
        .unwrap_or("");
    let tasks_by_id: BTreeMap<&str, &Task> = inputs
        .tasks
        .iter()
        .map(|task| (task.id.as_str(), task))
        .collect();
    let parsed: Vec<(
        &VerifiedFragment,
        Option<FragmentEvidence>,
        Option<DraftFragment>,
    )> = inputs
        .fragments
        .iter()
        .map(|row| (row, evidence_of(row), draft_of(row)))
        .collect();
    let mut schema_identities: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (_, _, draft) in &parsed {
        let Some(DraftFragment::Route(route)) = draft else {
            continue;
        };
        let identity = (route.method.as_str().to_owned(), route.path.clone());
        for element in flatten_route_fragment(route) {
            if let Some(reference) = element.ref_target.as_deref()
                && let Some(name) = schema_name_from_pointer(reference)
            {
                schema_identities
                    .entry(name)
                    .or_default()
                    .push(identity.clone());
            }
        }
    }
    let mut matches: Vec<ElementExplanation> = Vec::new();
    for (row, stored, _) in &parsed {
        let Some(stored) = stored else {
            continue;
        };
        let verification = verification_state(&row.verified_commit, pin).to_owned();
        for record in &stored.kept {
            let Some(citation) = record.citation.as_ref() else {
                continue;
            };
            if !citation_matches_range(citation, &query.file, range) {
                continue;
            }
            let observed_runs = if is_observed(&record.evidence) {
                let identities =
                    task_route_identities(&row.task_id, &tasks_by_id, &schema_identities, 0);
                matching_probe_runs(inputs.probe_runs, &identities)
            } else {
                Vec::new()
            };
            matches.push(ElementExplanation {
                task_id: row.task_id.clone(),
                pointer: record.pointer.clone(),
                element_kind: Some(record.element_kind.clone()),
                grade: record.evidence.clone(),
                citation: record.citation.clone(),
                depends_on: record.depends_on.clone(),
                dependency_status: Some(record.dependency_state().as_str().to_owned()),
                source_stage: source_stage(&record.evidence).to_owned(),
                observed_runs,
                verification: verification.clone(),
            });
        }
    }
    matches.sort_by(|left, right| {
        let left_citation = left.citation.as_ref();
        let right_citation = right.citation.as_ref();
        left_citation
            .map(|citation| citation.file.as_str())
            .cmp(&right_citation.map(|citation| citation.file.as_str()))
            .then_with(|| {
                left_citation
                    .map(|citation| citation.start_line)
                    .cmp(&right_citation.map(|citation| citation.start_line))
            })
            .then_with(|| {
                left_citation
                    .map(|citation| citation.end_line)
                    .cmp(&right_citation.map(|citation| citation.end_line))
            })
            .then_with(|| left.pointer.cmp(&right.pointer))
            .then_with(|| left.task_id.cmp(&right.task_id))
    });
    matches.dedup();
    let total = matches.len();
    let offset = query.offset.min(total);
    let page: Vec<ElementExplanation> = matches.into_iter().skip(offset).collect();
    let (matches, truncated) = take_bounded(page, query.limit.max(1));
    let (line_start, line_end) = match range {
        Some((start, end)) => (Some(start), Some(end)),
        None => (None, None),
    };
    CitationsResult {
        file: query.file.trim().to_owned(),
        line_start,
        line_end,
        returned: matches.len(),
        matches,
        total,
        offset,
        truncated,
    }
}

// ---------------------------------------------------------------------------
// changes
// ---------------------------------------------------------------------------

/// Bounded summary of a [`crate::changes::ChangeReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangesQueryResult {
    /// Full report metadata, with `changes` paged to the requested window.
    pub report: crate::changes::ChangeReport,
    /// Total classified changes before paging.
    pub total_changes: usize,
    /// Changes skipped before this page.
    pub offset: usize,
    /// Changes returned in `report.changes`.
    pub returned_changes: usize,
    /// Whether more changes follow this page.
    pub truncated: bool,
}

impl ChangesQueryResult {
    /// Page `report.changes` to `[offset, offset + limit)`, leaving the
    /// summary counts (which describe the full report) intact and recording
    /// the paging.
    #[must_use]
    pub fn new(mut report: crate::changes::ChangeReport, offset: usize, limit: usize) -> Self {
        let total_changes = report.changes.len();
        let limit = limit.max(1);
        let page: Vec<crate::changes::Change> = report
            .changes
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect();
        let returned_changes = page.len();
        report.changes = page;
        Self {
            report,
            total_changes,
            offset,
            returned_changes,
            truncated: total_changes > offset.saturating_add(returned_changes),
        }
    }
}
