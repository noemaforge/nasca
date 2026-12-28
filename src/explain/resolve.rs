use super::types::{FindingExplanation, FragmentInfo, RequeueExplanation};
use crate::app::{RequeuePayload, TaskPayload};
use crate::completeness::CompletenessRow;
use crate::core::discovery::Method;
use crate::io::pointer::{
    append_token, emitted_path, route_pointer, schema_pointer, unescape_token,
};
use crate::io::store::{Task, TaskKind};
use std::collections::{BTreeMap, BTreeSet};

/// Whether `pointer` equals `prefix` or lives beneath it.
pub(super) fn pointer_matches(pointer: &str, prefix: &str) -> bool {
    if pointer == prefix {
        return true;
    }
    pointer
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Parse `METHOD /path` (method case-insensitive, path starting with `/`).
pub(super) fn split_route_key(value: &str) -> Option<(Method, String)> {
    let (method, path) = value.split_once(' ')?;
    let method = Method::parse(method).ok()?;
    if !path.starts_with('/') {
        return None;
    }
    Some((method, path.to_owned()))
}

/// Stored route bases keyed by their unescaped `METHOD /path` route key, as
/// the workspace stores it and as the emitted contract spells it.
pub(super) fn route_keys_and_bases(
    tasks: &[Task],
    infos: &[FragmentInfo],
) -> BTreeMap<String, String> {
    let mut bases = BTreeMap::new();
    for task in tasks.iter().filter(|task| task.kind == TaskKind::Route) {
        if let Some((method, path)) = task.target_key.split_once(' ') {
            bases.insert(
                format!("{} {}", method.to_uppercase(), path),
                route_pointer(&method.to_uppercase(), path),
            );
        }
    }
    for info in infos {
        let Some(evidence) = info.evidence.as_ref() else {
            continue;
        };
        for record in &evidence.kept {
            let Some(rest) = record.pointer.strip_prefix("/paths/") else {
                continue;
            };
            let Some(token) = rest.split('/').next() else {
                continue;
            };
            if let Ok(key) = unescape_token(token)
                && !key.is_empty()
            {
                bases.insert(key, format!("/paths/{token}"));
            }
        }
    }
    let stored: Vec<(String, String)> = bases
        .iter()
        .map(|(key, base)| (key.clone(), base.clone()))
        .collect();
    for (key, base) in stored {
        if let Some((method, path)) = key.split_once(' ') {
            bases
                .entry(format!("{method} {}", emitted_path(path)))
                .or_insert(base);
        }
    }
    bases
}

/// Rewrite a pointer with an unescaped route token into its canonical
/// spelling, using the longest known route key.
pub(super) fn canonicalize_pointer(raw: &str, route_bases: &BTreeMap<String, String>) -> String {
    let Some(rest) = raw.strip_prefix("/paths/") else {
        return raw.to_owned();
    };
    let mut best: Option<(&str, &str)> = None;
    for (key, base) in route_bases {
        let matches = rest == key
            || rest
                .strip_prefix(key.as_str())
                .is_some_and(|suffix| suffix.starts_with('/'));
        if matches && best.is_none_or(|(best_key, _)| key.len() > best_key.len()) {
            best = Some((key.as_str(), base.as_str()));
        }
    }
    match best {
        Some((key, base)) => format!("{base}{}", &rest[key.len()..]),
        None => raw.to_owned(),
    }
}

/// Every schema name known from schema tasks or kept schema pointers.
pub(super) fn schema_names(tasks: &[Task], infos: &[FragmentInfo]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for task in tasks.iter().filter(|task| task.kind == TaskKind::Schema) {
        names.insert(task.target_key.clone());
    }
    for info in infos {
        let Some(evidence) = info.evidence.as_ref() else {
            continue;
        };
        for record in &evidence.kept {
            let Some(rest) = record.pointer.strip_prefix("/components/schemas/") else {
                continue;
            };
            if let Some(token) = rest.split('/').next()
                && let Ok(name) = unescape_token(token)
                && !name.is_empty()
            {
                names.insert(name);
            }
        }
    }
    names
}

/// Whether a bare target could be a schema spelling.
pub(super) fn schema_name_like(target: &str, names: &BTreeSet<String>) -> bool {
    names.contains(target)
        || target
            .split_once('.')
            .is_some_and(|(name, _)| names.contains(name))
}

/// Resolve a schema spelling (`User` or `User.email.nested`) to its schema
/// name and candidate pointer prefixes.
pub(super) fn resolve_schema_spec(
    spec: &str,
    names: &BTreeSet<String>,
) -> Option<(String, Vec<String>)> {
    if names.contains(spec) {
        return Some((spec.to_owned(), vec![schema_pointer(spec)]));
    }
    let (name, rest) = spec.split_once('.')?;
    if !names.contains(name) {
        return None;
    }
    let mut pointer = schema_pointer(name);
    for segment in rest.split('.') {
        pointer = append_token(&append_token(&pointer, "properties"), segment);
    }
    let mut prefixes = vec![pointer];
    // A property name may itself contain dots; also try the whole remainder.
    prefixes.push(append_token(
        &append_token(&schema_pointer(name), "properties"),
        rest,
    ));
    Some((name.to_owned(), prefixes))
}

/// Canonical pointer prefixes owned by a task.
pub(super) fn task_prefixes(task: &Task) -> Vec<String> {
    let mut prefixes = Vec::new();
    match task.kind {
        TaskKind::Route => {
            if let Some((method, path)) = task.target_key.split_once(' ') {
                if task.transport.as_deref() == Some("static_fallback") && path == "/*" {
                    prefixes.push(crate::io::pointer::static_fallback_pointer());
                } else {
                    prefixes.push(route_pointer(&method.to_uppercase(), path));
                }
            }
        }
        TaskKind::Schema => prefixes.push(schema_pointer(&task.target_key)),
        TaskKind::Requeue => {
            if let Some(payload) = requeue_payload(task) {
                if let Some(pointer) = payload.pointer {
                    prefixes.push(pointer);
                }
                if let Some((method, path)) = payload.target_key.split_once(' ') {
                    prefixes.push(route_pointer(&method.to_uppercase(), path));
                } else {
                    prefixes.push(schema_pointer(&payload.target_key));
                }
            }
        }
    }
    prefixes
}

/// Up to three nearest stored names for an unresolved target.
pub(super) fn suggest_targets(target: &str, tasks: &[Task], infos: &[FragmentInfo]) -> Vec<String> {
    let mut candidates: BTreeSet<String> = BTreeSet::new();
    for task in tasks {
        candidates.insert(task.id.clone());
        candidates.insert(task.target_key.clone());
    }
    for info in infos {
        if let Some(evidence) = info.evidence.as_ref() {
            for record in &evidence.kept {
                candidates.insert(record.pointer.clone());
            }
        }
    }
    let lower = target.to_lowercase();
    let mut ranked: Vec<(usize, usize, String)> = candidates
        .into_iter()
        .map(|candidate| {
            let candidate_lower = candidate.to_lowercase();
            let distance = if candidate_lower.contains(&lower) || lower.contains(&candidate_lower) {
                1
            } else {
                edit_distance(&lower, &candidate_lower)
            };
            (distance, candidate.len(), candidate)
        })
        .filter(|(distance, _, _)| *distance <= 4 || *distance <= target.len() / 2)
        .collect();
    ranked.sort();
    ranked.truncate(3);
    ranked
        .into_iter()
        .map(|(_, _, candidate)| candidate)
        .collect()
}

/// Levenshtein edit distance (two rolling rows).
pub(super) fn edit_distance(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    if left.is_empty() {
        return right.len();
    }
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current = vec![0usize; right.len() + 1];
    for (i, left_char) in left.iter().enumerate() {
        current[0] = i + 1;
        for (j, right_char) in right.iter().enumerate() {
            let substitution = previous[j] + usize::from(left_char != right_char);
            current[j + 1] = (previous[j + 1] + 1).min(current[j] + 1).min(substitution);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

/// Parse a task's stored payload as a requeue payload.
pub(super) fn requeue_payload(task: &Task) -> Option<RequeuePayload> {
    let raw = task.payload_json.as_deref()?;
    match TaskPayload::from_json(raw).ok()? {
        TaskPayload::Requeue(payload) => Some(payload),
        _ => None,
    }
}

/// Build the requeue provenance section, including the requeue chain
/// (this requeue -> canonical task -> sibling requeues).
pub(super) fn build_requeue_explanation(
    task: &Task,
    payload: RequeuePayload,
    tasks: &[Task],
) -> RequeueExplanation {
    let mut chain = vec![task.id.clone()];
    if let Some(canonical) = &payload.canonical_task_id {
        chain.push(canonical.clone());
        for other in tasks
            .iter()
            .filter(|other| other.kind == TaskKind::Requeue && other.id != task.id)
        {
            if requeue_payload(other).and_then(|payload| payload.canonical_task_id)
                == Some(canonical.clone())
            {
                chain.push(other.id.clone());
            }
        }
    }
    RequeueExplanation {
        task_id: task.id.clone(),
        status: task.status.as_str().to_owned(),
        reason: payload.reason,
        canonical_task_id: payload.canonical_task_id,
        pointer: payload.pointer,
        element_kind: payload.element_kind,
        expected: payload.expected,
        observed: payload.observed,
        http_status: payload.http_status,
        hygiene_finding: payload.hygiene_finding,
        dependency_reason: payload.dependency_reason,
        chain,
    }
}

/// Project a stored hygiene requeue onto a finding explanation.
///
/// Only findings persisted in requeue payloads are reported, so explain never
/// needs to inspect source files.
pub(super) fn finding_from_requeue(
    task: &Task,
    payload: &RequeuePayload,
) -> Option<FindingExplanation> {
    let code = payload.hygiene_finding.as_deref()?;
    Some(FindingExplanation {
        source: finding_source(code).to_owned(),
        kind: code.to_owned(),
        task_id: payload
            .canonical_task_id
            .clone()
            .or_else(|| Some(task.id.clone())),
        pointer: payload
            .pointer
            .clone()
            .unwrap_or_else(|| requeue_pointer(payload)),
        detail: requeue_detail(payload),
        confidence: None,
        expected: payload.expected.clone(),
        observed: payload.observed.clone(),
    })
}

/// Finding family for a stored hygiene code.
pub(super) fn finding_source(code: &str) -> &'static str {
    match code {
        "type-mismatch" => "type-mismatch",
        "nullability-mismatch"
        | "rename-mismatch"
        | "status-code-mismatch"
        | "request-response-swap" => "semantic",
        _ => "hygiene",
    }
}

/// Best-effort canonical pointer for a requeue without a stored pointer.
pub(super) fn requeue_pointer(payload: &RequeuePayload) -> String {
    if let Some((method, path)) = payload.target_key.split_once(' ') {
        route_pointer(&method.to_uppercase(), path)
    } else {
        schema_pointer(&payload.target_key)
    }
}

/// One-line detail for a stored requeue finding.
pub(super) fn requeue_detail(payload: &RequeuePayload) -> String {
    let mut detail = format!("{} requeue for {}", payload.reason, payload.target_key);
    if let Some(expected) = &payload.expected {
        detail.push_str(&format!("; expected {expected}"));
    }
    if let Some(observed) = &payload.observed {
        detail.push_str(&format!("; observed {observed}"));
    }
    if let Some(status) = payload.http_status {
        detail.push_str(&format!("; http status {status}"));
    }
    detail
}

/// The single non-requeue task whose canonical pointer prefixes `pointer`.
///
/// Returns `None` when no task matches or when several do: a pointer is never
/// attributed by guess. Requeue rows are ignored here; they are reported in
/// the requeue section unless explicitly targeted.
pub(super) fn unique_task_for_pointer<'a>(tasks: &'a [Task], pointer: &str) -> Option<&'a Task> {
    let mut matches = tasks
        .iter()
        .filter(|task| task.kind != TaskKind::Requeue)
        .filter(|task| {
            task_prefixes(task)
                .iter()
                .any(|prefix| pointer_matches(pointer, prefix))
        });
    let first = matches.next()?;
    if matches.next().is_some() {
        None
    } else {
        Some(first)
    }
}

/// The single non-requeue task subject named by all matching completeness rows.
///
/// Rows for the same subject collapse to one; two or more distinct subjects
/// are ambiguous and return `None` (never the first row's subject).
pub(super) fn unique_completeness_subject(
    rows: &[&CompletenessRow],
    tasks_by_id: &BTreeMap<&str, &Task>,
) -> Option<String> {
    let subjects: BTreeSet<&str> = rows
        .iter()
        .filter(|row| {
            tasks_by_id
                .get(row.subject.as_str())
                .is_some_and(|task| task.kind != TaskKind::Requeue)
        })
        .map(|row| row.subject.as_str())
        .collect();
    if subjects.len() == 1 {
        subjects.into_iter().next().map(str::to_owned)
    } else {
        None
    }
}
