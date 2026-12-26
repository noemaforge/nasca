//! Read-only query views over stored workspace state (issues #130 and #144).
//!
//! These are the functions behind the agent-facing MCP query tools
//! (`nasca_find_operation`, `nasca_impact`, `nasca_unknowns`, `nasca_evidence`,
//! `nasca_changes`, `nasca_find_schema`, `nasca_usages`, and
//! `nasca_citations`). Every query except `nasca_changes` reads
//! `.nasca/state.db` only - tasks and their payloads, verified fragment drafts
//! and kept-element evidence, the append-only drops log, probe runs, and the
//! derived completeness report - and never reads source files or writes to the
//! workspace. Draft elements and `$ref` edges are restricted to pointers
//! present in kept evidence; dropped/unverified draft elements are never
//! surfaced. `nasca_changes` delegates to [`crate::changes::run`], which reads
//! committed git revisions (and, in assembly mode, assembles them in throwaway
//! worktrees) without touching the real workspace.
//!
//! Every result is bounded: list sections are truncated to the requested
//! limit and report the total count plus a `truncated` flag; nested lists such
//! as `matched_properties` are capped at [`MAX_NESTED_ITEMS`] with total and
//! truncation metadata, so an agent always knows what it did not see. Queries
//! use typed filters only (no query DSL).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::app::{
    App, AppError, FragmentEvidence, RequeuePayload, RouteTaskPayload, SchemaTaskPayload,
    TaskPayload,
};
use crate::completeness::{
    CompletenessReport, CompletenessRow, CompletenessStatus, CompletenessTally, derive_completeness,
};
use crate::core::dependency::Dependency;
use crate::core::evidence::ElementKind;
use crate::core::fragment::{Citation, DraftFragment, PropertyDraft};
use crate::explain::{
    DropExplanation, ElementExplanation, ExplainInputs, ExplainQuery, FindingExplanation,
    TaskSummary, explain, is_observed, matching_probe_runs, source_stage,
};
use crate::io::pointer::{
    append_token, emitted_path, flatten_fragment, flatten_route_fragment, flatten_schema_fragment,
    route_pointer, schema_pointer, stored_spellings, unescape_token,
};
use crate::io::store::{DropRecord, Meta, ProbeRun, Task, TaskKind, TaskStatus, VerifiedFragment};

/// Upper bound accepted for one query section's `limit`.
pub const MAX_QUERY_LIMIT: usize = 200;

/// Maximum schema-reference nesting followed by [`usages`] before stopping,
/// matching the diff reference-walk discipline in [`crate::changes`].
pub const MAX_USAGE_DEPTH: usize = 32;

/// Maximum nested items retained per result (for example a schema's
/// `matched_properties` list) before setting the matching truncation flag.
pub const MAX_NESTED_ITEMS: usize = 200;

/// Parse a CLI/MCP `START-END` (or single `LINE`) line range into inclusive
/// 1-based bounds.
pub fn parse_line_range(value: &str) -> Result<(u32, u32), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("line range must not be empty".to_owned());
    }
    let (start, end) = if let Some((start, end)) = trimmed.split_once('-') {
        let start = start
            .trim()
            .parse::<u32>()
            .map_err(|_| format!("invalid line range {value:?}: expected START-END"))?;
        let end = end
            .trim()
            .parse::<u32>()
            .map_err(|_| format!("invalid line range {value:?}: expected START-END"))?;
        (start, end)
    } else {
        let line = trimmed
            .parse::<u32>()
            .map_err(|_| format!("invalid line range {value:?}: expected START-END"))?;
        (line, line)
    };
    if start == 0 {
        return Err("line range must start at 1".to_owned());
    }
    if end < start {
        return Err(format!(
            "invalid line range {value:?}: end line must be >= start line"
        ));
    }
    Ok((start, end))
}

/// Everything stored state contributes to one query.
pub struct QueryInputs<'a> {
    /// Every task row, in insertion order.
    pub tasks: &'a [Task],
    /// Every append-only drop row, in insertion order.
    pub drops: &'a [DropRecord],
    /// Every verified fragment row, ordered by task id.
    pub fragments: &'a [VerifiedFragment],
    /// Every probe run, ordered by id.
    pub probe_runs: &'a [ProbeRun],
    /// Derived contract-completeness report.
    pub completeness: &'a CompletenessReport,
    /// Workspace metadata (git pin, adapters).
    pub meta: Option<&'a Meta>,
}

/// Stored rows loaded once for one query.
struct StoredInputs {
    tasks: Vec<Task>,
    drops: Vec<DropRecord>,
    fragments: Vec<VerifiedFragment>,
    probe_runs: Vec<ProbeRun>,
    completeness: CompletenessReport,
    meta: Option<Meta>,
}

impl StoredInputs {
    fn inputs(&self) -> QueryInputs<'_> {
        QueryInputs {
            tasks: &self.tasks,
            drops: &self.drops,
            fragments: &self.fragments,
            probe_runs: &self.probe_runs,
            completeness: &self.completeness,
            meta: self.meta.as_ref(),
        }
    }
}

fn load_inputs(app: &App) -> Result<StoredInputs, AppError> {
    let store = app.store().ok_or_else(|| AppError::WorkspaceNotOpen {
        repo_root: app.repo_root().map(Path::to_path_buf),
    })?;
    let tasks = store.list_tasks(None, None)?;
    let drops = store.list_drops()?;
    let fragments = store.list_verified_fragments()?;
    let probe_runs = store.list_probe_runs()?;
    let meta = store.get_meta()?;
    let completeness = derive_completeness(&tasks, &fragments, &probe_runs, meta.as_ref());
    Ok(StoredInputs {
        tasks,
        drops,
        fragments,
        probe_runs,
        completeness,
        meta,
    })
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn payload_of(task: &Task) -> Option<TaskPayload> {
    task.payload_json
        .as_deref()
        .and_then(|raw| TaskPayload::from_json(raw).ok())
}

fn route_payload(task: &Task) -> Option<RouteTaskPayload> {
    match payload_of(task)? {
        TaskPayload::Route(payload) => Some(payload),
        _ => None,
    }
}

fn schema_payload(task: &Task) -> Option<SchemaTaskPayload> {
    match payload_of(task)? {
        TaskPayload::Schema(payload) => Some(payload),
        _ => None,
    }
}

fn requeue_payload(task: &Task) -> Option<RequeuePayload> {
    match payload_of(task)? {
        TaskPayload::Requeue(payload) => Some(payload),
        _ => None,
    }
}

fn draft_of(row: &VerifiedFragment) -> Option<DraftFragment> {
    serde_json::from_str(&row.fragment_json).ok()
}

fn evidence_of(row: &VerifiedFragment) -> Option<FragmentEvidence> {
    serde_json::from_str(&row.evidence_json).ok()
}

fn citation_of_drop(drop: &DropRecord) -> Option<Citation> {
    serde_json::from_str::<Option<Citation>>(&drop.citation_json)
        .ok()
        .flatten()
}

/// Canonical `(METHOD, path)` of a route task's target key.
fn route_parts(task: &Task) -> Option<(String, String)> {
    let (method, path) = task.target_key.split_once(' ')?;
    if method.is_empty() || path.is_empty() {
        return None;
    }
    Some((method.to_ascii_uppercase(), path.to_owned()))
}

/// First non-empty path segment: the derived service grouping.
fn service_of(path: &str) -> String {
    path.split('/')
        .find(|segment| !segment.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| "root".to_owned())
}

/// Nearest static resource segment (last segment that is not a `{param}`):
/// the derived tag when no framework view name is stored.
fn resource_of(path: &str) -> String {
    path.split('/')
        .rev()
        .find(|segment| !segment.is_empty() && !segment.starts_with('{'))
        .map(str::to_owned)
        .unwrap_or_else(|| service_of(path))
}

fn tag_of(path: &str, view_name: Option<&str>) -> String {
    view_name
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| resource_of(path))
}

fn grade_family(grade: &str) -> &'static str {
    match grade {
        "static" => "static",
        "cited" => "cited",
        "inferred" => "inferred",
        other if other.starts_with("observed:") => "observed",
        _ => "unknown",
    }
}

fn verification_state(verified_commit: &str, pin: &str) -> &'static str {
    if verified_commit.is_empty() || pin.is_empty() {
        crate::explain::VERIFICATION_UNKNOWN
    } else if verified_commit == pin {
        crate::explain::VERIFICATION_FRESH
    } else {
        crate::explain::VERIFICATION_STALE
    }
}

fn contains_text(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim();
    needle.is_empty() || haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// Whether a stored citation file names `target` exactly or is below it as a
/// directory prefix. Backslashes are treated as `/`.
fn file_matches(file: &str, target: &str) -> bool {
    let file = file.replace('\\', "/");
    let target = target.trim().replace('\\', "/");
    if target.is_empty() {
        return false;
    }
    if file == target {
        return true;
    }
    let prefix = target.trim_end_matches('/');
    file.starts_with(&format!("{prefix}/"))
}

/// Split a trailing `:LINE` off a target (`src/server.rs:12`).
fn split_file_line(target: &str) -> (String, Option<u32>) {
    if let Some((file, line)) = target.rsplit_once(':')
        && let Ok(line) = line.parse::<u32>()
    {
        return (file.to_owned(), Some(line));
    }
    (target.to_owned(), None)
}

fn citation_matches(citation: &Citation, file: &str, line: Option<u32>) -> bool {
    if !file_matches(&citation.file, file) {
        return false;
    }
    match line {
        Some(line) => citation.start_line <= line && line <= citation.end_line,
        None => true,
    }
}

fn span_overlaps(start: u32, end: u32, line: u32) -> bool {
    start <= line && line <= end
}

fn ranges_overlap(left_start: u32, left_end: u32, right_start: u32, right_end: u32) -> bool {
    left_start <= right_end && right_start <= left_end
}

/// Normalize a user-supplied file filter by trimming and dropping a leading
/// `./`, matching repo-relative stored citation paths.
fn normalize_query_file(file: &str) -> String {
    let trimmed = file.trim().replace('\\', "/");
    trimmed
        .strip_prefix("./")
        .map_or(trimmed.clone(), str::to_owned)
}

fn citation_matches_range(citation: &Citation, file: &str, range: Option<(u32, u32)>) -> bool {
    if !file_matches(&citation.file, &normalize_query_file(file)) {
        return false;
    }
    match range {
        Some((start, end)) => ranges_overlap(citation.start_line, citation.end_line, start, end),
        None => true,
    }
}

fn dependency_matches(
    dependency: &Dependency,
    file: &str,
    line: Option<u32>,
    names: &BTreeSet<String>,
) -> bool {
    let file_ok = file_matches(&dependency.file, file);
    let span_ok = match (line, dependency.span()) {
        (Some(line), Some((start, end))) => span_overlaps(start, end, line),
        (Some(_), None) => false,
        (None, _) => true,
    };
    let name_ok = dependency
        .name
        .as_deref()
        .is_some_and(|name| names.iter().any(|target| name_matches(name, target)));
    (file_ok && span_ok) || name_ok
}

fn name_matches(name: &str, target: &str) -> bool {
    name.eq_ignore_ascii_case(target)
        || name
            .to_lowercase()
            .starts_with(&format!("{}.", target.to_lowercase()))
}

/// Schema names a target spelling could denote: `User`, `schema:User`, or
/// `/components/schemas/User`.
fn schema_target_names(target: &str) -> Vec<String> {
    let mut names = vec![target.to_owned()];
    if let Some(name) = target.strip_prefix("schema:") {
        names.push(name.to_owned());
    }
    if let Some(pointer) = target.strip_prefix("/components/schemas/") {
        let token = pointer.split('/').next().unwrap_or(pointer);
        if let Ok(name) = unescape_token(token) {
            names.push(name);
        }
    }
    names.retain(|name| !name.trim().is_empty());
    names.sort();
    names.dedup();
    names
}

fn schema_name_from_pointer(pointer: &str) -> Option<String> {
    let rest = pointer.strip_prefix("/components/schemas/")?;
    let token = rest.split('/').next()?;
    unescape_token(token).ok()
}

fn route_key_matches(stored: &str, target: &str) -> bool {
    let Some((method, path)) = target.split_once(' ') else {
        return false;
    };
    if method.is_empty() || path.is_empty() {
        return false;
    }
    stored.eq_ignore_ascii_case(&format!("{} {}", method.to_ascii_uppercase(), path))
}

fn pointer_matches(pointer: &str, prefix: &str) -> bool {
    pointer == prefix || pointer.starts_with(&format!("{prefix}/"))
}

/// Cap one list section at `limit`, returning the retained items and whether
/// anything was dropped.
fn take_bounded<T>(items: Vec<T>, limit: usize) -> (Vec<T>, bool) {
    let truncated = items.len() > limit;
    let mut items = items;
    items.truncate(limit);
    (items, truncated)
}

/// Skip `offset` items then cap at `limit`, reporting whether more remain.
fn take_page<T>(items: Vec<T>, offset: usize, limit: usize) -> (Vec<T>, bool) {
    let total = items.len();
    let page: Vec<T> = items.into_iter().skip(offset).take(limit).collect();
    let truncated = total > offset.saturating_add(page.len());
    (page, truncated)
}

// ---------------------------------------------------------------------------
// find_operation
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// impact
// ---------------------------------------------------------------------------

/// One impact query: a pointer, task id, schema name, route key, or file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImpactQuery {
    /// Target spelling.
    pub target: String,
    /// Optional line narrowing a file target.
    pub line: Option<u32>,
    /// Maximum items per result section.
    pub limit: usize,
    /// Items to skip in every result section before the returned page.
    pub offset: usize,
}

/// One task matched by an [`ImpactQuery`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactTaskRef {
    /// Canonical task id.
    pub task_id: String,
    /// Task kind (`schema`, `route`, `requeue`).
    pub kind: String,
    /// Lifecycle status.
    pub status: String,
    /// Canonical target key.
    pub target_key: String,
}

/// One route depending on an [`ImpactQuery`] target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactRoute {
    /// Route task id.
    pub task_id: String,
    /// `METHOD /path`.
    pub operation: String,
    /// Task lifecycle status.
    pub status: String,
    /// Why the route is a dependent, sorted and de-duplicated.
    pub reasons: Vec<String>,
    /// Kept elements stored for the route.
    pub kept: usize,
    /// Probe runs attributed to the route.
    pub observed_runs: usize,
}

/// One declared dependency matching an [`ImpactQuery`] target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactDependency {
    /// Owning task id.
    pub task_id: String,
    /// Pointer of the element carrying the dependency.
    pub pointer: String,
    /// The recorded dependency.
    pub dependency: Dependency,
}

/// One stored fragment element citing the queried file/line/pointer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactCitation {
    /// Owning task id.
    pub task_id: String,
    /// Element pointer, when the citation belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// Element kind, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_kind: Option<String>,
    /// Where the citation was found: `fragment`, `handler`, `kept`, or `drop`.
    pub source: String,
    /// Evidence grade for kept elements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<String>,
    /// Drop reason for rejected elements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_reason: Option<String>,
    /// The stored citation.
    pub citation: Citation,
}

/// One requeue task affecting an [`ImpactQuery`] target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactRequeue {
    /// Requeue task id.
    pub task_id: String,
    /// Lifecycle status.
    pub status: String,
    /// Stable requeue reason.
    pub reason: String,
    /// Canonical fragment task this requeue answers, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_task_id: Option<String>,
    /// Affected element pointer, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// Affected element kind, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_kind: Option<String>,
    /// Vimanam hygiene finding code, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hygiene_finding: Option<String>,
    /// Why a dependency went stale, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_reason: Option<String>,
}

/// Total counts for each [`ImpactResult`] section before truncation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactCounts {
    /// Matched tasks.
    pub matched_tasks: usize,
    /// Dependent routes.
    pub dependent_routes: usize,
    /// Matching dependency edges.
    pub dependency_edges: usize,
    /// Matching citations.
    pub citing_fragments: usize,
    /// Matching requeues.
    pub requeues: usize,
    /// Matching completeness unknowns.
    pub completeness_unknowns: usize,
}

/// Bounded result of [`impact`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactResult {
    /// Target as queried (trimmed).
    pub target: String,
    /// Whether anything in stored state matched the target.
    pub resolved: bool,
    /// Matched tasks.
    pub matched_tasks: Vec<ImpactTaskRef>,
    /// Routes depending on the target.
    pub dependent_routes: Vec<ImpactRoute>,
    /// Declared dependencies matching the target.
    pub dependency_edges: Vec<ImpactDependency>,
    /// Stored citations matching the target file/line/pointer.
    pub citing_fragments: Vec<ImpactCitation>,
    /// Requeue tasks affecting the target.
    pub requeues: Vec<ImpactRequeue>,
    /// Completeness rows classified `unknown` for the target.
    pub completeness_unknowns: Vec<CompletenessRow>,
    /// Section totals before truncation.
    pub counts: ImpactCounts,
    /// Whether any section was truncated.
    pub truncated: bool,
    /// Resolution notes.
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Find what depends on a pointer, task, schema, route key, or file.
pub fn impact(app: &App, query: &ImpactQuery) -> Result<ImpactResult, AppError> {
    let inputs = load_inputs(app)?;
    Ok(impact_in(query, &inputs.inputs()))
}

/// Pure [`impact`] over loaded rows.
#[must_use]
pub fn impact_in(query: &ImpactQuery, inputs: &QueryInputs<'_>) -> ImpactResult {
    let target = query.target.trim();
    let limit = query.limit.max(1);
    let (file_target, file_line) = split_file_line(target);
    let line = query.line.or(file_line);

    let mut matched_task_ids: BTreeSet<String> = BTreeSet::new();
    let mut schema_names: BTreeSet<String> = BTreeSet::new();
    let mut route_keys: BTreeSet<String> = BTreeSet::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    let pointers: BTreeSet<String> = if target.starts_with('/') {
        let route_keys = inputs
            .tasks
            .iter()
            .filter(|task| task.kind == TaskKind::Route)
            .map(|task| task.target_key.as_str());
        let mut pointers = BTreeSet::from([target.to_owned()]);
        pointers.extend(stored_spellings(target, route_keys));
        pointers
    } else {
        BTreeSet::new()
    };

    // Exact task id.
    for task in inputs.tasks {
        if task.id == target {
            matched_task_ids.insert(task.id.clone());
        }
    }
    // Schema name / schema pointer / `schema:` task spelling.
    let schema_candidates = schema_target_names(target);
    for task in inputs.tasks {
        if task.kind == TaskKind::Schema
            && schema_candidates
                .iter()
                .any(|name| task.target_key.eq_ignore_ascii_case(name))
        {
            schema_names.insert(task.target_key.clone());
            matched_task_ids.insert(task.id.clone());
        }
    }
    for pointer in &pointers {
        if let Some(name) = schema_name_from_pointer(pointer) {
            schema_names.insert(name);
        }
    }
    // A schema pointer denotes the same schema by name for dependency
    // matching as a bare schema name does.
    names.extend(schema_names.iter().cloned());
    // Route key.
    for task in inputs.tasks {
        let emitted = task
            .target_key
            .split_once(' ')
            .map(|(method, path)| format!("{method} {}", emitted_path(path)));
        if task.kind == TaskKind::Route
            && (route_key_matches(&task.target_key, target)
                || emitted.is_some_and(|key| route_key_matches(&key, target)))
        {
            route_keys.insert(task.target_key.clone());
            matched_task_ids.insert(task.id.clone());
        }
    }
    // Declared dependency names and stored schema names.
    for fragment in inputs.fragments {
        if let Some(stored) = evidence_of(fragment) {
            for kept in &stored.kept {
                for dependency in &kept.depends_on {
                    if let Some(name) = dependency.name.as_deref()
                        && name_matches(name, target)
                    {
                        names.insert(name.to_owned());
                    }
                }
            }
        }
        if let Some(DraftFragment::Schema(schema)) = draft_of(fragment)
            && name_matches(&schema.name, target)
        {
            names.insert(schema.name.clone());
            schema_names.insert(schema.name.clone());
        }
    }

    // Pointer resolution: a canonical-pointer target matches stored element
    // pointers from fragment drafts, kept evidence, and drops. Matching an
    // element marks its owning task, so a route pointer selects that route and
    // a schema pointer selects that schema.
    if !pointers.is_empty() {
        for fragment in inputs.fragments {
            if let Some(draft) = draft_of(fragment)
                && flatten_fragment(&draft).iter().any(|element| {
                    pointers
                        .iter()
                        .any(|prefix| pointer_matches(&element.pointer, prefix))
                })
            {
                matched_task_ids.insert(fragment.task_id.clone());
            }
            if let Some(stored) = evidence_of(fragment)
                && stored.kept.iter().any(|kept| {
                    pointers
                        .iter()
                        .any(|prefix| pointer_matches(&kept.pointer, prefix))
                })
            {
                matched_task_ids.insert(fragment.task_id.clone());
            }
        }
        for drop in inputs.drops {
            if pointers
                .iter()
                .any(|prefix| pointer_matches(&drop.pointer, prefix))
            {
                matched_task_ids.insert(drop.task_id.clone());
            }
        }
    }

    // Matched task rows (including requeues whose canonical owner matched).
    for task in inputs.tasks {
        let matched = matched_task_ids.contains(&task.id)
            || (task.kind == TaskKind::Schema && schema_names.contains(&task.target_key))
            || (task.kind == TaskKind::Route && route_keys.contains(&task.target_key));
        if matched {
            matched_task_ids.insert(task.id.clone());
        }
    }
    let requeue_dependents: Vec<String> = inputs
        .tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Requeue)
        .filter(|task| {
            requeue_payload(task)
                .and_then(|payload| payload.canonical_task_id)
                .is_some_and(|canonical| matched_task_ids.contains(&canonical))
        })
        .map(|task| task.id.clone())
        .collect();
    matched_task_ids.extend(requeue_dependents);

    let mut matched_tasks: Vec<ImpactTaskRef> = inputs
        .tasks
        .iter()
        .filter(|task| matched_task_ids.contains(&task.id))
        .map(|task| ImpactTaskRef {
            task_id: task.id.clone(),
            kind: task.kind.as_str().to_owned(),
            status: task.status.as_str().to_owned(),
            target_key: task.target_key.clone(),
        })
        .collect();
    matched_tasks.sort_by(|left, right| left.task_id.cmp(&right.task_id));

    // Every route's schemas and citations, plus dependency edges.
    let mut dependent_routes: Vec<ImpactRoute> = Vec::new();
    let mut dependency_edges: Vec<ImpactDependency> = Vec::new();
    let mut citing_fragments: Vec<ImpactCitation> = Vec::new();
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
        let mut reasons: BTreeSet<String> = BTreeSet::new();
        if matched_task_ids.contains(&task.id) || route_keys.contains(&task.target_key) {
            reasons.insert("target".to_owned());
        }
        if let Some(route) = route {
            for element in flatten_fragment(&DraftFragment::Route(Box::new(route.clone()))) {
                let pointer_hit = pointers
                    .iter()
                    .any(|prefix| pointer_matches(&element.pointer, prefix));
                if pointer_hit {
                    reasons.insert("target".to_owned());
                }
                if let Some(reference) = element.ref_target.as_deref()
                    && let Some(name) = schema_name_from_pointer(reference)
                    && schema_names.contains(&name)
                {
                    reasons.insert(format!("schema {name}"));
                }
                if let Some(citation) = element.citation.as_ref() {
                    let citation_hit = citation_matches(citation, &file_target, line);
                    if citation_hit {
                        reasons.insert("cites target".to_owned());
                    }
                    if citation_hit || pointer_hit {
                        citing_fragments.push(ImpactCitation {
                            task_id: task.id.clone(),
                            pointer: Some(element.pointer.clone()),
                            element_kind: element.kind.map(|kind| kind.as_str().to_owned()),
                            source: "fragment".to_owned(),
                            grade: None,
                            drop_reason: None,
                            citation: citation.clone(),
                        });
                    }
                }
            }
            if citation_matches(&route.handler_citation, &file_target, line) {
                reasons.insert("cites target".to_owned());
                citing_fragments.push(ImpactCitation {
                    task_id: task.id.clone(),
                    pointer: None,
                    element_kind: Some("handler".to_owned()),
                    source: "handler".to_owned(),
                    grade: None,
                    drop_reason: None,
                    citation: route.handler_citation.clone(),
                });
            }
        }
        if let Some(payload) = payload.as_ref() {
            for seed in &payload.schema_seeds {
                if schema_names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(seed))
                {
                    reasons.insert(format!("handler seed {seed}"));
                }
            }
        }
        let mut kept_count = 0usize;
        if let Some(row) = fragment
            && let Some(stored) = evidence_of(row)
        {
            for kept in &stored.kept {
                kept_count += 1;
                let pointer_hit = pointers
                    .iter()
                    .any(|prefix| pointer_matches(&kept.pointer, prefix));
                for dependency in &kept.depends_on {
                    if dependency_matches(dependency, &file_target, line, &names) || pointer_hit {
                        reasons.insert(format!("dependency {}", dependency.kind.as_str()));
                    }
                }
            }
        }
        let observed_runs =
            crate::explain::matching_probe_runs(inputs.probe_runs, &[(method, path.clone())]).len();
        if !reasons.is_empty() {
            dependent_routes.push(ImpactRoute {
                task_id: task.id.clone(),
                operation: task.target_key.clone(),
                status: task.status.as_str().to_owned(),
                reasons: reasons.into_iter().collect(),
                kept: kept_count,
                observed_runs,
            });
        }
    }
    dependent_routes.sort_by(|left, right| left.operation.cmp(&right.operation));
    // Kept evidence and declared dependencies from every fragment kind, so a
    // schema's own citation and dependencies are included, not only routes'.
    for task in inputs.tasks {
        let Some(row) = inputs.fragments.iter().find(|row| row.task_id == task.id) else {
            continue;
        };
        let Some(stored) = evidence_of(row) else {
            continue;
        };
        for kept in &stored.kept {
            let pointer_hit = pointers
                .iter()
                .any(|prefix| pointer_matches(&kept.pointer, prefix));
            if let Some(citation) = kept.citation.as_ref() {
                let citation_hit = citation_matches(citation, &file_target, line);
                if citation_hit || pointer_hit {
                    citing_fragments.push(ImpactCitation {
                        task_id: task.id.clone(),
                        pointer: Some(kept.pointer.clone()),
                        element_kind: Some(kept.element_kind.clone()),
                        source: "kept".to_owned(),
                        grade: Some(kept.evidence.clone()),
                        drop_reason: None,
                        citation: citation.clone(),
                    });
                }
            }
            for dependency in &kept.depends_on {
                if dependency_matches(dependency, &file_target, line, &names) || pointer_hit {
                    dependency_edges.push(ImpactDependency {
                        task_id: task.id.clone(),
                        pointer: kept.pointer.clone(),
                        dependency: dependency.clone(),
                    });
                }
            }
        }
    }
    dependency_edges.sort_by(|left, right| {
        left.task_id
            .cmp(&right.task_id)
            .then_with(|| left.pointer.cmp(&right.pointer))
            .then_with(|| left.dependency.cmp(&right.dependency))
    });
    dependency_edges.dedup();
    for drop in inputs.drops {
        let pointer_hit = pointers
            .iter()
            .any(|prefix| pointer_matches(&drop.pointer, prefix));
        if let Some(citation) = citation_of_drop(drop)
            && (citation_matches(&citation, &file_target, line) || pointer_hit)
        {
            citing_fragments.push(ImpactCitation {
                task_id: drop.task_id.clone(),
                pointer: Some(drop.pointer.clone()),
                element_kind: Some(drop.element_kind.clone()),
                source: "drop".to_owned(),
                grade: None,
                drop_reason: Some(drop.drop_reason.clone()),
                citation,
            });
        }
    }
    citing_fragments.sort_by(|left, right| {
        left.task_id
            .cmp(&right.task_id)
            .then_with(|| left.pointer.cmp(&right.pointer))
            .then_with(|| left.source.cmp(&right.source))
            .then_with(|| left.citation.file.cmp(&right.citation.file))
            .then_with(|| left.citation.start_line.cmp(&right.citation.start_line))
    });
    citing_fragments.dedup();

    let dependent_route_ids: BTreeSet<String> = dependent_routes
        .iter()
        .map(|route| route.task_id.clone())
        .collect();
    let mut requeues: Vec<ImpactRequeue> = Vec::new();
    for task in inputs.tasks {
        if task.kind != TaskKind::Requeue {
            continue;
        }
        let Some(payload) = requeue_payload(task) else {
            continue;
        };
        let canonical_matches = payload
            .canonical_task_id
            .as_deref()
            .is_some_and(|canonical| {
                matched_task_ids.contains(canonical) || dependent_route_ids.contains(canonical)
            });
        let pointer_match = payload.pointer.as_deref().is_some_and(|pointer| {
            pointers
                .iter()
                .any(|prefix| pointer_matches(pointer, prefix))
        });
        let target_matches =
            schema_names.contains(&payload.target_key) || route_keys.contains(&payload.target_key);
        let self_match = task.id == target;
        if canonical_matches || pointer_match || target_matches || self_match {
            requeues.push(ImpactRequeue {
                task_id: task.id.clone(),
                status: task.status.as_str().to_owned(),
                reason: payload.reason,
                canonical_task_id: payload.canonical_task_id,
                pointer: payload.pointer,
                element_kind: payload.element_kind,
                hygiene_finding: payload.hygiene_finding,
                dependency_reason: payload.dependency_reason,
            });
        }
    }
    requeues.sort_by(|left, right| left.task_id.cmp(&right.task_id));

    let mut completeness_unknowns: Vec<CompletenessRow> = inputs
        .completeness
        .rows
        .iter()
        .filter(|row| row.status == CompletenessStatus::Unknown)
        .filter(|row| {
            matched_task_ids.contains(&row.subject)
                || dependent_route_ids.contains(&row.subject)
                || schema_names
                    .iter()
                    .any(|name| row.subject == format!("schema:{name}"))
                || row.workspace_pointer().is_some_and(|pointer| {
                    pointers
                        .iter()
                        .any(|prefix| pointer_matches(pointer, prefix))
                })
        })
        .cloned()
        .collect();
    completeness_unknowns.sort_by(|left, right| {
        left.subject
            .cmp(&right.subject)
            .then_with(|| left.capability.cmp(&right.capability))
    });

    let counts = ImpactCounts {
        matched_tasks: matched_tasks.len(),
        dependent_routes: dependent_routes.len(),
        dependency_edges: dependency_edges.len(),
        citing_fragments: citing_fragments.len(),
        requeues: requeues.len(),
        completeness_unknowns: completeness_unknowns.len(),
    };
    let resolved = counts.matched_tasks > 0
        || counts.dependent_routes > 0
        || counts.dependency_edges > 0
        || counts.citing_fragments > 0
        || counts.requeues > 0
        || counts.completeness_unknowns > 0;

    let mut notes = Vec::new();
    if !schema_names.is_empty() {
        notes.push(format!(
            "matched schema(s): {}",
            schema_names.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if !route_keys.is_empty() {
        notes.push(format!(
            "matched route(s): {}",
            route_keys.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if !pointers.is_empty() {
        notes.push(format!(
            "matched pointer prefix(es): {}",
            pointers.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if let Some(line) = line {
        notes.push(format!("restricted to line {line} of matching citations"));
    }
    if !resolved {
        notes.push(format!(
            "no stored task, schema, route, pointer, dependency, or citation matched {target:?}"
        ));
    }

    let offset = query.offset;
    let (matched_tasks, a) = take_page(matched_tasks, offset, limit);
    let (dependent_routes, b) = take_page(dependent_routes, offset, limit);
    let (dependency_edges, c) = take_page(dependency_edges, offset, limit);
    let (citing_fragments, d) = take_page(citing_fragments, offset, limit);
    let (requeues, e) = take_page(requeues, offset, limit);
    let (completeness_unknowns, f) = take_page(completeness_unknowns, offset, limit);

    ImpactResult {
        target: target.to_owned(),
        resolved,
        matched_tasks,
        dependent_routes,
        dependency_edges,
        citing_fragments,
        requeues,
        completeness_unknowns,
        counts,
        truncated: a || b || c || d || e || f,
        notes,
    }
}

// ---------------------------------------------------------------------------
// unknowns
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// find_schema
// ---------------------------------------------------------------------------

/// Filters for [`find_schemas`]. Every set field must match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FindSchemaQuery {
    /// Schema name substring (case-insensitive).
    pub schema: Option<String>,
    /// Property name/path substring (case-insensitive).
    pub property: Option<String>,
    /// Exact JSON schema type (`string`, `integer`, `number`, `boolean`,
    /// `array`, `object`, `null`; case-insensitive).
    pub schema_type: Option<String>,
    /// Exact property format (`uuid`, `date-time`, ...; case-insensitive).
    pub format: Option<String>,
    /// Evidence grade filter (`static`, `cited`, `inferred`, `observed`,
    /// `observed:<n>`, or `unknown`). `unknown` matches missing grades
    /// (dropped/unverified/pending elements) and unrecognized grade spellings.
    pub grade: Option<String>,
    /// Observed-status filter: `true` requires a present `observed:<n>`
    /// grade; `false` requires a present non-observed grade (missing grades
    /// match neither).
    pub observed: Option<bool>,
    /// Maximum schema matches returned.
    pub limit: usize,
    /// Schema matches skipped before the returned page.
    pub offset: usize,
}

/// One matched schema property with its canonical pointer and stored
/// citation/grade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaPropertyMatch {
    /// Property name (leaf; array item schemas use `items`).
    pub name: String,
    /// Dotted property path (`address.city`; array item paths end in `[]`).
    pub path: String,
    /// Canonical RFC 6901 pointer of the property.
    pub pointer: String,
    /// JSON schema type spelling.
    pub schema_type: String,
    /// Optional format spelling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Shared schema reference target, when this property is a `$ref`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_ref: Option<String>,
    /// Whether the property is required.
    pub required: bool,
    /// Verified citation, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
    /// Stored evidence grade, when the property is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<String>,
}

/// One schema matching a [`FindSchemaQuery`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaMatch {
    /// Schema name.
    pub schema: String,
    /// Owning schema task id.
    pub task_id: String,
    /// Task status when stored, else `verified`.
    pub status: String,
    /// Canonical schema declaration pointer.
    pub pointer: String,
    /// Schema declaration citation, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
    /// Schema declaration evidence grade, when kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<String>,
    /// Properties matching the property/type/format/grade filters, or every
    /// kept property when no property-level filter was supplied. Capped at
    /// [`MAX_NESTED_ITEMS`].
    pub matched_properties: Vec<SchemaPropertyMatch>,
    /// Total matching properties before the nested cap.
    pub matched_properties_total: usize,
    /// Whether `matched_properties_total > matched_properties.len()`.
    pub matched_properties_truncated: bool,
}

/// Bounded result of [`find_schemas`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaSearchResult {
    /// Matching schemas for this page, sorted by `(schema, task_id)`.
    pub matches: Vec<SchemaMatch>,
    /// Total matching schemas before paging.
    pub total: usize,
    /// Schema matches returned.
    pub returned: usize,
    /// Schema matches skipped.
    pub offset: usize,
    /// Whether `total > offset + returned`.
    pub truncated: bool,
}

#[derive(Debug, Clone)]
struct SchemaPropertyCandidate {
    pointer: String,
    name: String,
    path: String,
    schema_type: String,
    format: Option<String>,
    schema_ref: Option<String>,
    required: bool,
    citation: Option<Citation>,
    grade: Option<String>,
}

#[derive(Debug, Clone)]
struct SchemaCandidate {
    schema: String,
    task_id: String,
    status: String,
    pointer: String,
    citation: Option<Citation>,
    grade: Option<String>,
    properties: Vec<SchemaPropertyCandidate>,
}

fn collect_property_candidates(
    name: &str,
    path: &str,
    pointer: String,
    property: &PropertyDraft,
    out: &mut Vec<SchemaPropertyCandidate>,
) {
    out.push(SchemaPropertyCandidate {
        pointer: pointer.clone(),
        name: name.to_owned(),
        path: path.to_owned(),
        schema_type: property.schema_type.as_str().to_owned(),
        format: property.format.clone(),
        schema_ref: property.schema_ref.clone(),
        required: property.required,
        citation: Some(property.citation.clone()),
        grade: None,
    });
    if !property.properties.is_empty() {
        let properties_pointer = append_token(&pointer, "properties");
        for (child_name, child) in &property.properties {
            let child_pointer = append_token(&properties_pointer, child_name);
            let child_path = format!("{path}.{child_name}");
            collect_property_candidates(child_name, &child_path, child_pointer, child, out);
        }
    }
    if let Some(items) = &property.items {
        let item_pointer = append_token(&pointer, "items");
        let item_path = format!("{path}[]");
        collect_property_candidates("items", &item_path, item_pointer, items, out);
    }
}

fn schema_properties(
    properties: &BTreeMap<String, PropertyDraft>,
    schema_pointer_value: &str,
) -> Vec<SchemaPropertyCandidate> {
    let properties_pointer = append_token(schema_pointer_value, "properties");
    let mut out = Vec::new();
    for (name, property) in properties {
        let pointer = append_token(&properties_pointer, name);
        collect_property_candidates(name, name, pointer, property, &mut out);
    }
    out
}

fn grade_filter_family(grade: Option<&str>) -> &'static str {
    match grade {
        None => "unknown",
        Some(grade) if grade.eq_ignore_ascii_case("static") => "static",
        Some(grade) if grade.eq_ignore_ascii_case("cited") => "cited",
        Some(grade) if grade.eq_ignore_ascii_case("inferred") => "inferred",
        Some(grade) if grade.starts_with("observed:") => "observed",
        Some(_) => "unknown",
    }
}

fn grade_filter_matches(
    grade: Option<&str>,
    grade_filter: Option<&str>,
    observed: Option<bool>,
) -> bool {
    if let Some(filter) = grade_filter
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let filter_lower = filter.to_ascii_lowercase();
        let matches = match filter_lower.as_str() {
            "observed" => matches!(grade, Some(grade) if grade.starts_with("observed:")),
            "unknown" => grade_filter_family(grade) == "unknown",
            "static" | "cited" | "inferred" => grade_filter_family(grade) == filter_lower,
            _ => grade.is_some_and(|grade| grade.eq_ignore_ascii_case(&filter_lower)),
        };
        if !matches {
            return false;
        }
    }
    if let Some(observed) = observed {
        let Some(grade) = grade else {
            return false;
        };
        let is_observed = grade.starts_with("observed:");
        if is_observed != observed {
            return false;
        }
    }
    true
}

/// Search stored schema tasks and verified schema fragments (read-only).
pub fn find_schemas(app: &App, query: &FindSchemaQuery) -> Result<SchemaSearchResult, AppError> {
    let inputs = load_inputs(app)?;
    Ok(find_schemas_in(query, &inputs.inputs()))
}

/// Pure [`find_schemas`] over loaded rows.
#[must_use]
pub fn find_schemas_in(query: &FindSchemaQuery, inputs: &QueryInputs<'_>) -> SchemaSearchResult {
    let mut candidates: BTreeMap<String, SchemaCandidate> = BTreeMap::new();
    for task in inputs.tasks {
        if task.kind != TaskKind::Schema {
            continue;
        }
        candidates.insert(
            task.id.clone(),
            SchemaCandidate {
                schema: task.target_key.clone(),
                task_id: task.id.clone(),
                status: task.status.as_str().to_owned(),
                pointer: schema_pointer(&task.target_key),
                citation: None,
                grade: None,
                properties: Vec::new(),
            },
        );
    }
    for fragment in inputs.fragments {
        let Some(DraftFragment::Schema(schema)) = draft_of(fragment) else {
            continue;
        };
        let pointer = schema_pointer(&schema.name);
        let stored_evidence = evidence_of(fragment);
        let kept: BTreeMap<&str, &crate::app::KeptElementRecord> = stored_evidence
            .as_ref()
            .map(|stored| {
                stored
                    .kept
                    .iter()
                    .map(|record| (record.pointer.as_str(), record))
                    .collect()
            })
            .unwrap_or_default();
        let declaration = kept.get(pointer.as_str()).copied();
        let mut properties: Vec<SchemaPropertyCandidate> =
            schema_properties(&schema.properties, &pointer)
                .into_iter()
                .filter_map(|mut property| {
                    let record = kept.get(property.pointer.as_str()).copied()?;
                    property.citation = record.citation.clone();
                    property.grade = Some(record.evidence.clone());
                    Some(property)
                })
                .collect();
        properties.shrink_to_fit();
        let candidate = candidates
            .entry(fragment.task_id.clone())
            .or_insert_with(|| SchemaCandidate {
                schema: schema.name.clone(),
                task_id: fragment.task_id.clone(),
                status: "verified".to_owned(),
                pointer: pointer.clone(),
                citation: None,
                grade: None,
                properties: Vec::new(),
            });
        candidate.schema = schema.name.clone();
        candidate.pointer = pointer;
        candidate.citation = declaration.and_then(|record| record.citation.clone());
        candidate.grade = declaration.map(|record| record.evidence.clone());
        candidate.properties = properties;
    }

    let schema_filter = query
        .schema
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let property_filter = query
        .property
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let type_filter = query
        .schema_type
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let format_filter = query
        .format
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let grade_filter = query.grade.as_deref();
    let has_property_field_filter =
        property_filter.is_some() || type_filter.is_some() || format_filter.is_some();
    let has_grade_filter = grade_filter.is_some() || query.observed.is_some();
    let property_filter_active = has_property_field_filter || has_grade_filter;

    let mut matches = Vec::new();
    for candidate in candidates.into_values() {
        if let Some(filter) = schema_filter
            && !contains_text(&candidate.schema, filter)
        {
            continue;
        }
        let property_matches = |property: &SchemaPropertyCandidate| -> bool {
            if let Some(filter) = property_filter
                && !(contains_text(&property.name, filter) || contains_text(&property.path, filter))
            {
                return false;
            }
            if let Some(filter) = type_filter
                && !property.schema_type.eq_ignore_ascii_case(filter)
            {
                return false;
            }
            if let Some(filter) = format_filter
                && !property
                    .format
                    .as_deref()
                    .is_some_and(|format| format.eq_ignore_ascii_case(filter))
            {
                return false;
            }
            !(has_grade_filter
                && !grade_filter_matches(property.grade.as_deref(), grade_filter, query.observed))
        };
        let mut matched_properties: Vec<SchemaPropertyMatch> = candidate
            .properties
            .into_iter()
            .filter(|property| !property_filter_active || property_matches(property))
            .map(|property| SchemaPropertyMatch {
                name: property.name,
                path: property.path,
                pointer: property.pointer,
                schema_type: property.schema_type,
                format: property.format,
                schema_ref: property.schema_ref,
                required: property.required,
                citation: property.citation,
                grade: property.grade,
            })
            .collect();
        if has_property_field_filter && matched_properties.is_empty() {
            continue;
        }
        if has_grade_filter
            && !has_property_field_filter
            && matched_properties.is_empty()
            && !grade_filter_matches(candidate.grade.as_deref(), grade_filter, query.observed)
        {
            continue;
        }
        matched_properties.sort_by(|left, right| {
            left.pointer
                .cmp(&right.pointer)
                .then_with(|| left.name.cmp(&right.name))
                .then_with(|| left.path.cmp(&right.path))
        });
        let matched_properties_total = matched_properties.len();
        let matched_properties_truncated = matched_properties_total > MAX_NESTED_ITEMS;
        matched_properties.truncate(MAX_NESTED_ITEMS);
        matches.push(SchemaMatch {
            schema: candidate.schema,
            task_id: candidate.task_id,
            status: candidate.status,
            pointer: candidate.pointer,
            citation: candidate.citation,
            grade: candidate.grade,
            matched_properties,
            matched_properties_total,
            matched_properties_truncated,
        });
    }
    matches.sort_by(|left, right| {
        left.schema
            .cmp(&right.schema)
            .then_with(|| left.task_id.cmp(&right.task_id))
    });
    let total = matches.len();
    let offset = query.offset.min(total);
    let page: Vec<SchemaMatch> = matches.into_iter().skip(offset).collect();
    let (matches, truncated) = take_bounded(page, query.limit.max(1));
    SchemaSearchResult {
        returned: matches.len(),
        matches,
        total,
        offset,
        truncated,
    }
}

// ---------------------------------------------------------------------------
// usages
// ---------------------------------------------------------------------------

/// Input for [`usages`]: a schema name or canonical schema pointer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsagesQuery {
    /// Schema name (`User`, `schema:User`) or schema pointer
    /// (`/components/schemas/User`).
    pub target: String,
    /// Maximum operation usages returned.
    pub limit: usize,
    /// Operation usages skipped before the returned page.
    pub offset: usize,
}

/// One operation that references a schema directly or transitively through
/// `$ref` chains.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationUsage {
    /// Route task id (`route:GET /api/runs`).
    pub task_id: String,
    /// Canonical operation key (`GET /api/runs`).
    pub operation: String,
    /// HTTP method.
    pub method: String,
    /// Route path.
    pub path: String,
    /// Route task status when stored.
    pub status: String,
    /// Canonical operation pointer.
    pub operation_pointer: String,
    /// Schema names from the first schema the operation references through
    /// the target schema, ending at the queried schema.
    pub schema_chain: Vec<String>,
    /// Canonical `$ref` pointer at each hop, in operation-to-target order.
    pub reference_path: Vec<String>,
    /// Number of intermediate schema hops (`schema_chain.len() - 1`; `0` is a
    /// direct operation reference).
    pub depth: usize,
}

/// Bounded result of [`usages`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsagesResult {
    /// Target as queried (trimmed).
    pub target: String,
    /// Canonical stored schema name when resolved, otherwise the queried
    /// target spelling unchanged (trimmed).
    pub schema: String,
    /// Whether the queried schema exists in stored state.
    pub resolved: bool,
    /// Referencing operations for this page, sorted by `(path, method,
    /// task_id)`.
    pub operations: Vec<OperationUsage>,
    /// Total referencing operations before paging.
    pub total: usize,
    /// Operation usages returned.
    pub returned: usize,
    /// Operation usages skipped.
    pub offset: usize,
    /// Whether `total > offset + returned`.
    pub truncated: bool,
    /// Maximum schema-reference nesting followed.
    pub depth_limit: usize,
    /// Resolution and traversal notes.
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
struct RouteUsageInfo {
    task_id: String,
    operation: String,
    method: String,
    path: String,
    status: String,
    operation_pointer: String,
}

#[derive(Debug, Clone)]
enum UsageReferrer {
    Schema {
        source: String,
        reference_pointer: String,
    },
    Route {
        task_id: String,
        reference_pointer: String,
    },
}

/// Find every operation that references a schema directly or transitively
/// through stored `$ref` chains (read-only).
pub fn usages(app: &App, query: &UsagesQuery) -> Result<UsagesResult, AppError> {
    let inputs = load_inputs(app)?;
    Ok(usages_in(query, &inputs.inputs()))
}

/// Pure [`usages`] over loaded rows.
#[must_use]
pub fn usages_in(query: &UsagesQuery, inputs: &QueryInputs<'_>) -> UsagesResult {
    let target_input = query.target.trim();
    let mut routes: BTreeMap<String, RouteUsageInfo> = BTreeMap::new();
    for task in inputs.tasks {
        if task.kind != TaskKind::Route {
            continue;
        }
        let Some((method, path)) = route_parts(task) else {
            continue;
        };
        let is_static_fallback = path == crate::io::pointer::STATIC_FALLBACK_PATH
            && (task.transport.as_deref()
                == Some(crate::core::discovery::Transport::StaticFallback.as_str())
                || route_payload(task).is_some_and(|payload| {
                    payload.transport == crate::core::discovery::Transport::StaticFallback
                }));
        let operation_pointer = if is_static_fallback {
            crate::io::pointer::static_fallback_pointer()
        } else {
            route_pointer(&method, &path)
        };
        routes.insert(
            task.id.clone(),
            RouteUsageInfo {
                task_id: task.id.clone(),
                operation: task.target_key.clone(),
                method,
                path,
                status: task.status.as_str().to_owned(),
                operation_pointer,
            },
        );
    }

    let mut schema_refs: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut route_refs: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut known_schemas: BTreeSet<String> = inputs
        .tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Schema)
        .map(|task| task.target_key.clone())
        .collect();

    for fragment in inputs.fragments {
        let Some(draft) = draft_of(fragment) else {
            continue;
        };
        let stored_evidence = evidence_of(fragment);
        let kept_pointers: BTreeSet<&str> = stored_evidence
            .as_ref()
            .map(|stored| {
                stored
                    .kept
                    .iter()
                    .map(|record| record.pointer.as_str())
                    .collect()
            })
            .unwrap_or_default();
        match draft {
            DraftFragment::Schema(schema) => {
                if kept_pointers.contains(schema_pointer(&schema.name).as_str()) {
                    known_schemas.insert(schema.name.clone());
                }
                let mut edges = Vec::new();
                for element in flatten_schema_fragment(&schema) {
                    if !kept_pointers.contains(element.pointer.as_str()) {
                        continue;
                    }
                    if let Some(reference) = element.ref_target.as_deref()
                        && let Some(target) = schema_name_from_pointer(reference)
                    {
                        known_schemas.insert(target.clone());
                        edges.push((target, append_token(&element.pointer, "$ref")));
                    }
                }
                schema_refs
                    .entry(schema.name.clone())
                    .or_default()
                    .extend(edges);
            }
            DraftFragment::Route(route) => {
                let task_id = fragment.task_id.clone();
                let operation_pointer = crate::io::pointer::route_fragment_pointer(&route);
                if stored_evidence.is_some() {
                    let route_info =
                        routes
                            .entry(task_id.clone())
                            .or_insert_with(|| RouteUsageInfo {
                                task_id: task_id.clone(),
                                operation: route.target_key(),
                                method: route.method.as_str().to_owned(),
                                path: route.path.clone(),
                                status: "verified".to_owned(),
                                operation_pointer: operation_pointer.clone(),
                            });
                    route_info.operation = route.target_key();
                    route_info.method = route.method.as_str().to_owned();
                    route_info.path = route.path.clone();
                    route_info.operation_pointer = operation_pointer;
                }
                let mut edges = Vec::new();
                for element in flatten_route_fragment(&route) {
                    if !kept_pointers.contains(element.pointer.as_str()) {
                        continue;
                    }
                    if let Some(reference) = element.ref_target.as_deref()
                        && let Some(target) = schema_name_from_pointer(reference)
                    {
                        known_schemas.insert(target.clone());
                        edges.push((target, append_token(&element.pointer, "$ref")));
                    }
                }
                route_refs.entry(task_id).or_default().extend(edges);
            }
        }
    }

    let candidates = schema_target_names(target_input);
    // An exact spelling wins over a case-insensitive one, so `user` never
    // resolves to a distinct `User` schema that sorts first.
    let resolved_schema = known_schemas
        .iter()
        .find(|name| candidates.iter().any(|candidate| *name == candidate))
        .or_else(|| {
            known_schemas.iter().find(|name| {
                candidates
                    .iter()
                    .any(|candidate| name.eq_ignore_ascii_case(candidate))
            })
        })
        .cloned();
    let schema = resolved_schema
        .clone()
        .unwrap_or_else(|| target_input.to_owned());
    let resolved = resolved_schema.is_some();
    let mut notes = Vec::new();
    if !resolved && !target_input.is_empty() {
        notes.push(format!("no stored schema matched {target_input:?}"));
    }

    let mut referrers: BTreeMap<String, Vec<UsageReferrer>> = BTreeMap::new();
    for (source, edges) in &schema_refs {
        for (target, reference_pointer) in edges {
            referrers
                .entry(target.clone())
                .or_default()
                .push(UsageReferrer::Schema {
                    source: source.clone(),
                    reference_pointer: reference_pointer.clone(),
                });
        }
    }
    for (task_id, edges) in &route_refs {
        for (target, reference_pointer) in edges {
            referrers
                .entry(target.clone())
                .or_default()
                .push(UsageReferrer::Route {
                    task_id: task_id.clone(),
                    reference_pointer: reference_pointer.clone(),
                });
        }
    }
    for list in referrers.values_mut() {
        list.sort_by(|left, right| match (left, right) {
            (
                UsageReferrer::Schema {
                    source: left_source,
                    reference_pointer: left_pointer,
                },
                UsageReferrer::Schema {
                    source: right_source,
                    reference_pointer: right_pointer,
                },
            ) => left_source
                .cmp(right_source)
                .then_with(|| left_pointer.cmp(right_pointer)),
            (
                UsageReferrer::Route {
                    task_id: left_task,
                    reference_pointer: left_pointer,
                },
                UsageReferrer::Route {
                    task_id: right_task,
                    reference_pointer: right_pointer,
                },
            ) => left_task
                .cmp(right_task)
                .then_with(|| left_pointer.cmp(right_pointer)),
            (UsageReferrer::Schema { .. }, UsageReferrer::Route { .. }) => std::cmp::Ordering::Less,
            (UsageReferrer::Route { .. }, UsageReferrer::Schema { .. }) => {
                std::cmp::Ordering::Greater
            }
        });
    }

    let mut visited_schemas: BTreeSet<String> = BTreeSet::new();
    let mut operation_usages: BTreeMap<String, OperationUsage> = BTreeMap::new();
    let mut depth_limited = false;
    if resolved {
        visited_schemas.insert(schema.clone());
        let mut queue: VecDeque<(String, Vec<String>, Vec<String>, usize)> = VecDeque::new();
        queue.push_back((schema.clone(), vec![schema.clone()], Vec::new(), 0));
        while let Some((current, chain, reference_path, depth)) = queue.pop_front() {
            let Some(list) = referrers.get(&current) else {
                continue;
            };
            for referrer in list {
                match referrer {
                    UsageReferrer::Route {
                        task_id,
                        reference_pointer,
                    } => {
                        let Some(info) = routes.get(task_id) else {
                            continue;
                        };
                        let mut path = Vec::with_capacity(reference_path.len() + 1);
                        path.push(reference_pointer.clone());
                        path.extend(reference_path.iter().cloned());
                        operation_usages
                            .entry(task_id.clone())
                            .or_insert_with(|| OperationUsage {
                                task_id: info.task_id.clone(),
                                operation: info.operation.clone(),
                                method: info.method.clone(),
                                path: info.path.clone(),
                                status: info.status.clone(),
                                operation_pointer: info.operation_pointer.clone(),
                                schema_chain: chain.clone(),
                                reference_path: path,
                                depth,
                            });
                    }
                    UsageReferrer::Schema {
                        source,
                        reference_pointer,
                    } => {
                        if visited_schemas.contains(source) {
                            continue;
                        }
                        if depth >= MAX_USAGE_DEPTH {
                            depth_limited = true;
                            continue;
                        }
                        visited_schemas.insert(source.clone());
                        let mut next_chain = Vec::with_capacity(chain.len() + 1);
                        next_chain.push(source.clone());
                        next_chain.extend(chain.iter().cloned());
                        let mut next_path = Vec::with_capacity(reference_path.len() + 1);
                        next_path.push(reference_pointer.clone());
                        next_path.extend(reference_path.iter().cloned());
                        queue.push_back((source.clone(), next_chain, next_path, depth + 1));
                    }
                }
            }
        }
    }
    if depth_limited {
        notes.push(format!(
            "traversal stopped at the {MAX_USAGE_DEPTH}-hop nesting cap"
        ));
    }

    let mut operations: Vec<OperationUsage> = operation_usages.into_values().collect();
    operations.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.method.cmp(&right.method))
            .then_with(|| left.task_id.cmp(&right.task_id))
    });
    let total = operations.len();
    let offset = query.offset.min(total);
    let page: Vec<OperationUsage> = operations.into_iter().skip(offset).collect();
    let (operations, truncated) = take_bounded(page, query.limit.max(1));
    UsagesResult {
        target: target_input.to_owned(),
        schema,
        resolved,
        returned: operations.len(),
        operations,
        total,
        offset,
        truncated,
        depth_limit: MAX_USAGE_DEPTH,
        notes,
    }
}

// ---------------------------------------------------------------------------
// citations
// ---------------------------------------------------------------------------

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
