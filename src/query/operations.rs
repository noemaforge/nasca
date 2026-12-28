use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::app::{App, AppError};
use crate::core::fragment::DraftFragment;
use crate::io::pointer::{emitted_path, flatten_fragment, route_pointer};
use crate::io::store::{DropRecord, ProbeRun, Task, TaskKind, VerifiedFragment};

use super::common::*;

/// Filters for [`find_operations`]. Every set field must match; `text` is a
/// free-text search over all operation fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FindOperationQuery {
    /// Free text matched against method, path, handler, summary, tag, service,
    /// schema refs, and task id.
    pub text: Option<String>,
    /// Exact HTTP method (case-insensitive).
    pub method: Option<String>,
    /// Path substring (case-insensitive).
    pub path: Option<String>,
    /// Glob pattern matched against the path with [`crate::adapters::glob`]
    /// semantics.
    pub pattern: Option<String>,
    /// Handler citation file/snippet, view name, or operation citation text.
    pub handler: Option<String>,
    /// Operation summary or description text.
    pub summary: Option<String>,
    /// Derived tag (stored view name, else the nearest static resource
    /// segment).
    pub tag: Option<String>,
    /// Derived service grouping (first path segment).
    pub service: Option<String>,
    /// Maximum matches returned.
    pub limit: usize,
    /// Matches to skip before the returned page.
    pub offset: usize,
}

/// Evidence counts for one operation task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationEvidence {
    /// Kept elements stored for the task.
    pub kept: usize,
    /// Rejected elements recorded for the task.
    pub dropped: usize,
    /// Kept elements by grade family (`static`, `cited`, `inferred`,
    /// `observed`, `unknown`).
    pub grades: BTreeMap<String, usize>,
    /// Probe runs attributed to the operation's route.
    pub observed_runs: usize,
    /// Fragment verification against the workspace pin (`fresh`, `stale`,
    /// `unknown`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<String>,
}

/// One operation matching a [`FindOperationQuery`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationMatch {
    /// Canonical task id (`route:GET /api/runs`).
    pub task_id: String,
    /// HTTP method.
    pub method: String,
    /// Route path.
    pub path: String,
    /// Task lifecycle status.
    pub status: String,
    /// Route transport, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// Discovery source, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_source: Option<String>,
    /// Derived service grouping.
    pub service: String,
    /// Derived tag.
    pub tag: String,
    /// Verified operation summary, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Verified operation description, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Handler citation `file:line` or stored view name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
    /// Pointer of the operation in the emitted contract.
    pub spec_pointer: String,
    /// Component schema names referenced by the operation or its seeds.
    #[serde(default)]
    pub schemas: Vec<String>,
    /// Evidence counts for the operation.
    pub evidence: OperationEvidence,
}

/// Bounded result of [`find_operations`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationSearchResult {
    /// Matching operations for this page, sorted by `(path, method, task_id)`.
    pub matches: Vec<OperationMatch>,
    /// Total matches before pagination.
    pub total: usize,
    /// Matches returned.
    pub returned: usize,
    /// Matches skipped.
    pub offset: usize,
    /// Whether `total > offset + returned`.
    pub truncated: bool,
}

/// Search stored route tasks and verified route fragments.
pub fn find_operations(
    app: &App,
    query: &FindOperationQuery,
) -> Result<OperationSearchResult, AppError> {
    let inputs = load_inputs(app)?;
    Ok(find_operations_in(query, &inputs.inputs()))
}

/// Pure [`find_operations`] over loaded rows.
#[must_use]
pub fn find_operations_in(
    query: &FindOperationQuery,
    inputs: &QueryInputs<'_>,
) -> OperationSearchResult {
    let pin = inputs
        .meta
        .map(|meta| meta.git_commit.as_str())
        .unwrap_or("");
    let mut matches = Vec::new();
    for task in inputs.tasks {
        if task.kind != TaskKind::Route {
            continue;
        }
        let Some((method, path)) = route_parts(task) else {
            continue;
        };
        let payload = route_payload(task);
        let fragment = inputs.fragments.iter().find(|row| row.task_id == task.id);
        let draft = fragment.and_then(draft_of);
        let route = match &draft {
            Some(DraftFragment::Route(route)) => Some(route.as_ref()),
            _ => None,
        };
        let view_name = payload
            .as_ref()
            .and_then(|payload| payload.view_name.as_deref());
        let service = service_of(&path);
        let tag = tag_of(&path, view_name);
        let summary = route.and_then(|route| route.summary.clone());
        let description = route.and_then(|route| route.description.clone());
        let handler = route
            .map(|route| {
                format!(
                    "{}:{}",
                    route.handler_citation.file, route.handler_citation.start_line
                )
            })
            .or_else(|| view_name.map(str::to_owned));
        let mut schemas: BTreeSet<String> = BTreeSet::new();
        if let Some(route) = route {
            for element in flatten_fragment(&DraftFragment::Route(Box::new(route.clone()))) {
                if let Some(reference) = element.ref_target.as_deref()
                    && let Some(name) = schema_name_from_pointer(reference)
                {
                    schemas.insert(name);
                }
            }
        }
        if let Some(payload) = payload.as_ref() {
            schemas.extend(payload.schema_seeds.iter().cloned());
        }
        let evidence = operation_evidence(
            task,
            &method,
            &path,
            fragment,
            pin,
            inputs.drops,
            inputs.probe_runs,
        );
        let handler_haystack = format!(
            "{} {}",
            view_name.unwrap_or(""),
            route
                .map(|route| format!(
                    "{} {} {}",
                    route.handler_citation.file,
                    route.handler_citation.snippet,
                    route.operation_citation.snippet
                ))
                .unwrap_or_default()
        );
        let summary_haystack = format!(
            "{} {}",
            summary.as_deref().unwrap_or(""),
            description.as_deref().unwrap_or("")
        );
        let text_haystack = format!(
            "{} {} {} {} {} {} {} {} {}",
            method,
            path,
            service,
            tag,
            handler.as_deref().unwrap_or(""),
            handler_haystack,
            summary_haystack,
            schemas.iter().cloned().collect::<Vec<_>>().join(" "),
            task.id
        );

        if let Some(text) = query.text.as_deref()
            && !contains_text(&text_haystack, text)
        {
            continue;
        }
        if let Some(method_filter) = query.method.as_deref()
            && !method.eq_ignore_ascii_case(method_filter.trim())
        {
            continue;
        }
        if let Some(path_filter) = query.path.as_deref()
            && !contains_text(&path, path_filter)
        {
            continue;
        }
        if let Some(pattern) = query.pattern.as_deref()
            && !crate::adapters::glob::glob_pattern_matches(pattern, &path)
        {
            continue;
        }
        if let Some(handler_filter) = query.handler.as_deref()
            && !contains_text(&handler_haystack, handler_filter)
        {
            continue;
        }
        if let Some(summary_filter) = query.summary.as_deref()
            && !contains_text(&summary_haystack, summary_filter)
        {
            continue;
        }
        if let Some(tag_filter) = query.tag.as_deref()
            && !contains_text(&tag, tag_filter)
        {
            continue;
        }
        if let Some(service_filter) = query.service.as_deref()
            && !contains_text(&service, service_filter)
        {
            continue;
        }

        let spec_pointer = if path == crate::io::pointer::STATIC_FALLBACK_PATH
            && route.is_some_and(crate::io::pointer::is_static_fallback_route)
        {
            crate::io::pointer::static_fallback_pointer()
        } else {
            route_pointer(&method, &emitted_path(&path))
        };
        matches.push(OperationMatch {
            task_id: task.id.clone(),
            method,
            path,
            status: task.status.as_str().to_owned(),
            transport: task.transport.clone(),
            discovery_source: task.discovery_source.clone(),
            service,
            tag,
            summary,
            description,
            handler,
            spec_pointer,
            schemas: schemas.into_iter().collect(),
            evidence,
        });
    }
    matches.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.method.cmp(&right.method))
            .then_with(|| left.task_id.cmp(&right.task_id))
    });
    let total = matches.len();
    let offset = query.offset.min(total);
    let page: Vec<OperationMatch> = matches.into_iter().skip(offset).collect();
    let (matches, truncated) = take_bounded(page, query.limit.max(1));
    OperationSearchResult {
        returned: matches.len(),
        matches,
        total,
        offset,
        truncated,
    }
}

#[allow(clippy::too_many_arguments)]
fn operation_evidence(
    task: &Task,
    method: &str,
    path: &str,
    fragment: Option<&VerifiedFragment>,
    pin: &str,
    drops: &[DropRecord],
    probe_runs: &[ProbeRun],
) -> OperationEvidence {
    let mut evidence = OperationEvidence {
        dropped: drops
            .iter()
            .filter(|drop| {
                drop.task_id == task.id && drop.drop_reason != crate::app::REASON_REMOVED_SINCE
            })
            .count(),
        ..OperationEvidence::default()
    };
    if let Some(row) = fragment {
        evidence.verification = Some(verification_state(&row.verified_commit, pin).to_owned());
        if let Some(stored) = evidence_of(row) {
            for kept in &stored.kept {
                evidence.kept += 1;
                *evidence
                    .grades
                    .entry(grade_family(&kept.evidence).to_owned())
                    .or_default() += 1;
            }
        }
    }
    evidence.observed_runs =
        crate::explain::matching_probe_runs(probe_runs, &[(method.to_owned(), path.to_owned())])
            .len();
    evidence
}
