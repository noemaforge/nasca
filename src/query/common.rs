use std::collections::BTreeSet;
use std::path::Path;

use crate::completeness::{CompletenessReport, derive_completeness};

use crate::app::{
    App, AppError, FragmentEvidence, RequeuePayload, RouteTaskPayload, SchemaTaskPayload,
    TaskPayload,
};
use crate::core::dependency::Dependency;
use crate::core::fragment::{Citation, DraftFragment};
use crate::io::pointer::unescape_token;
use crate::io::store::{DropRecord, Meta, ProbeRun, Task, VerifiedFragment};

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
pub(super) struct StoredInputs {
    pub(super) tasks: Vec<Task>,
    pub(super) drops: Vec<DropRecord>,
    pub(super) fragments: Vec<VerifiedFragment>,
    pub(super) probe_runs: Vec<ProbeRun>,
    pub(super) completeness: CompletenessReport,
    pub(super) meta: Option<Meta>,
}

impl StoredInputs {
    pub(super) fn inputs(&self) -> QueryInputs<'_> {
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

pub(super) fn load_inputs(app: &App) -> Result<StoredInputs, AppError> {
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

pub(super) fn payload_of(task: &Task) -> Option<TaskPayload> {
    task.payload_json
        .as_deref()
        .and_then(|raw| TaskPayload::from_json(raw).ok())
}

pub(super) fn route_payload(task: &Task) -> Option<RouteTaskPayload> {
    match payload_of(task)? {
        TaskPayload::Route(payload) => Some(payload),
        _ => None,
    }
}

pub(super) fn schema_payload(task: &Task) -> Option<SchemaTaskPayload> {
    match payload_of(task)? {
        TaskPayload::Schema(payload) => Some(payload),
        _ => None,
    }
}

pub(super) fn requeue_payload(task: &Task) -> Option<RequeuePayload> {
    match payload_of(task)? {
        TaskPayload::Requeue(payload) => Some(payload),
        _ => None,
    }
}

pub(super) fn draft_of(row: &VerifiedFragment) -> Option<DraftFragment> {
    serde_json::from_str(&row.fragment_json).ok()
}

pub(super) fn evidence_of(row: &VerifiedFragment) -> Option<FragmentEvidence> {
    serde_json::from_str(&row.evidence_json).ok()
}

pub(super) fn citation_of_drop(drop: &DropRecord) -> Option<Citation> {
    serde_json::from_str::<Option<Citation>>(&drop.citation_json)
        .ok()
        .flatten()
}

/// Canonical `(METHOD, path)` of a route task's target key.
pub(super) fn route_parts(task: &Task) -> Option<(String, String)> {
    let (method, path) = task.target_key.split_once(' ')?;
    if method.is_empty() || path.is_empty() {
        return None;
    }
    Some((method.to_ascii_uppercase(), path.to_owned()))
}

/// First non-empty path segment: the derived service grouping.
pub(super) fn service_of(path: &str) -> String {
    path.split('/')
        .find(|segment| !segment.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| "root".to_owned())
}

/// Nearest static resource segment (last segment that is not a `{param}`):
/// the derived tag when no framework view name is stored.
pub(super) fn resource_of(path: &str) -> String {
    path.split('/')
        .rev()
        .find(|segment| !segment.is_empty() && !segment.starts_with('{'))
        .map(str::to_owned)
        .unwrap_or_else(|| service_of(path))
}

pub(super) fn tag_of(path: &str, view_name: Option<&str>) -> String {
    view_name
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| resource_of(path))
}

pub(super) fn grade_family(grade: &str) -> &'static str {
    match grade {
        "static" => "static",
        "cited" => "cited",
        "inferred" => "inferred",
        other if other.starts_with("observed:") => "observed",
        _ => "unknown",
    }
}

pub(super) fn verification_state(verified_commit: &str, pin: &str) -> &'static str {
    if verified_commit.is_empty() || pin.is_empty() {
        crate::explain::VERIFICATION_UNKNOWN
    } else if verified_commit == pin {
        crate::explain::VERIFICATION_FRESH
    } else {
        crate::explain::VERIFICATION_STALE
    }
}

pub(super) fn contains_text(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim();
    needle.is_empty() || haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// Whether a stored citation file names `target` exactly or is below it as a
/// directory prefix. Backslashes are treated as `/`.
pub(super) fn file_matches(file: &str, target: &str) -> bool {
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
pub(super) fn split_file_line(target: &str) -> (String, Option<u32>) {
    if let Some((file, line)) = target.rsplit_once(':')
        && let Ok(line) = line.parse::<u32>()
    {
        return (file.to_owned(), Some(line));
    }
    (target.to_owned(), None)
}

pub(super) fn citation_matches(citation: &Citation, file: &str, line: Option<u32>) -> bool {
    if !file_matches(&citation.file, file) {
        return false;
    }
    match line {
        Some(line) => citation.start_line <= line && line <= citation.end_line,
        None => true,
    }
}

pub(super) fn span_overlaps(start: u32, end: u32, line: u32) -> bool {
    start <= line && line <= end
}

pub(super) fn ranges_overlap(
    left_start: u32,
    left_end: u32,
    right_start: u32,
    right_end: u32,
) -> bool {
    left_start <= right_end && right_start <= left_end
}

/// Normalize a user-supplied file filter by trimming and dropping a leading
/// `./`, matching repo-relative stored citation paths.
pub(super) fn normalize_query_file(file: &str) -> String {
    let trimmed = file.trim().replace('\\', "/");
    trimmed
        .strip_prefix("./")
        .map_or(trimmed.clone(), str::to_owned)
}

pub(super) fn citation_matches_range(
    citation: &Citation,
    file: &str,
    range: Option<(u32, u32)>,
) -> bool {
    if !file_matches(&citation.file, &normalize_query_file(file)) {
        return false;
    }
    match range {
        Some((start, end)) => ranges_overlap(citation.start_line, citation.end_line, start, end),
        None => true,
    }
}

pub(super) fn dependency_matches(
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

pub(super) fn name_matches(name: &str, target: &str) -> bool {
    name.eq_ignore_ascii_case(target)
        || name
            .to_lowercase()
            .starts_with(&format!("{}.", target.to_lowercase()))
}

/// Schema names a target spelling could denote: `User`, `schema:User`, or
/// `/components/schemas/User`.
pub(super) fn schema_target_names(target: &str) -> Vec<String> {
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

pub(super) fn schema_name_from_pointer(pointer: &str) -> Option<String> {
    let rest = pointer.strip_prefix("/components/schemas/")?;
    let token = rest.split('/').next()?;
    unescape_token(token).ok()
}

pub(super) fn route_key_matches(stored: &str, target: &str) -> bool {
    let Some((method, path)) = target.split_once(' ') else {
        return false;
    };
    if method.is_empty() || path.is_empty() {
        return false;
    }
    stored.eq_ignore_ascii_case(&format!("{} {}", method.to_ascii_uppercase(), path))
}

pub(super) fn pointer_matches(pointer: &str, prefix: &str) -> bool {
    pointer == prefix || pointer.starts_with(&format!("{prefix}/"))
}

/// Cap one list section at `limit`, returning the retained items and whether
/// anything was dropped.
pub(super) fn take_bounded<T>(items: Vec<T>, limit: usize) -> (Vec<T>, bool) {
    let truncated = items.len() > limit;
    let mut items = items;
    items.truncate(limit);
    (items, truncated)
}

/// Skip `offset` items then cap at `limit`, reporting whether more remain.
pub(super) fn take_page<T>(items: Vec<T>, offset: usize, limit: usize) -> (Vec<T>, bool) {
    let total = items.len();
    let page: Vec<T> = items.into_iter().skip(offset).take(limit).collect();
    let truncated = total > offset.saturating_add(page.len());
    (page, truncated)
}
