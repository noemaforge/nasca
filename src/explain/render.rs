use super::resolve::requeue_payload;
use super::types::{
    Explanation, FragmentInfo, ObservedRun, STAGE_ADAPTER, STAGE_DRAFT, STAGE_INFERRED,
    STAGE_PROBE, STAGE_UNKNOWN, TaskSummary, VERIFICATION_FRESH, VERIFICATION_STALE,
    VERIFICATION_UNKNOWN,
};
use crate::app::TaskPayload;
use crate::core::fragment::DraftFragment;
use crate::io::pointer::{flatten_fragment, schema_pointer};
use crate::io::probe_runner::{ProbeRunSummary, canonical_step_path, canonical_stored_path};
use crate::io::store::{ProbeRun, Task, TaskKind, timestamp_plus_secs};
use std::collections::BTreeMap;

/// Stable evidence stage for a grade spelling.
pub(crate) fn source_stage(grade: &str) -> &'static str {
    match grade {
        "static" => STAGE_ADAPTER,
        "cited" => STAGE_DRAFT,
        "inferred" => STAGE_INFERRED,
        other if other.starts_with("observed:") => STAGE_PROBE,
        _ => STAGE_UNKNOWN,
    }
}

/// Whether a grade spelling is an `observed:n` grade.
pub(crate) fn is_observed(grade: &str) -> bool {
    grade.starts_with("observed:")
}

/// Verification state of a fragment against the workspace pin.
pub(crate) fn verification_state(verified_commit: &str, pin: &str) -> &'static str {
    if verified_commit.is_empty() || pin.is_empty() {
        VERIFICATION_UNKNOWN
    } else if verified_commit == pin {
        VERIFICATION_FRESH
    } else {
        VERIFICATION_STALE
    }
}

/// Build the task summary for `task`, attaching stored fragment provenance.
pub(super) fn task_summary(task: &Task, info: Option<&FragmentInfo>, pin: &str) -> TaskSummary {
    let payload = task
        .payload_json
        .as_deref()
        .and_then(|raw| TaskPayload::from_json(raw).ok());
    let (payload_kind, source_kind, transport, excluded_reason) = match &payload {
        Some(TaskPayload::Schema(schema)) => (
            Some("schema".to_owned()),
            Some(schema.source_kind.as_str().to_owned()),
            None,
            schema.excluded_reason.clone(),
        ),
        Some(TaskPayload::Route(route)) => (
            Some("route".to_owned()),
            None,
            Some(route.transport.as_str().to_owned()),
            None,
        ),
        Some(TaskPayload::Requeue(requeue)) => (
            Some("requeue".to_owned()),
            requeue.source_kind.map(|kind| kind.as_str().to_owned()),
            None,
            None,
        ),
        None => (None, None, None, None),
    };
    let lease_expires_at = task
        .claimed_at
        .as_deref()
        .and_then(|claimed| timestamp_plus_secs(claimed, task.lease_secs));
    TaskSummary {
        task_id: task.id.clone(),
        kind: task.kind.as_str().to_owned(),
        target_key: task.target_key.clone(),
        status: task.status.as_str().to_owned(),
        claim_id: task.claim_id.clone(),
        claimed_at: task.claimed_at.clone(),
        lease_ttl_secs: task.lease_secs,
        lease_expires_at,
        discovery_source: task.discovery_source.clone(),
        transport: transport.or_else(|| task.transport.clone()),
        payload_kind,
        source_kind,
        excluded_reason,
        verified_at: info
            .map(|info| info.verified_at.clone())
            .filter(|v| !v.is_empty()),
        verified_commit: info
            .map(|info| info.verified_commit.clone())
            .filter(|v| !v.is_empty()),
        nasca_version: info
            .map(|info| info.nasca_version.clone())
            .filter(|v| !v.is_empty()),
        verification: info.map(|info| {
            if info.verified_commit.is_empty() {
                VERIFICATION_UNKNOWN.to_owned()
            } else {
                verification_state(&info.verified_commit, pin).to_owned()
            }
        }),
        kept_elements: info
            .and_then(|info| info.evidence.as_ref())
            .map_or(0, |evidence| evidence.kept.len()),
    }
}

/// Route identities (`METHOD`, path) a task's elements can be attributed to.
///
/// Route tasks use their target key. Schema tasks use every stored route
/// fragment that references the schema by `$ref`. Requeue tasks follow their
/// canonical task id.
pub(super) fn route_identities_for_task(
    task_id: &str,
    tasks_by_id: &BTreeMap<&str, &Task>,
    infos: &[FragmentInfo],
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
        TaskKind::Schema => {
            let ref_pointer = schema_pointer(&task.target_key);
            let mut identities = Vec::new();
            for info in infos {
                let Some(DraftFragment::Route(route)) = info.draft.as_ref() else {
                    continue;
                };
                let references = flatten_fragment(&DraftFragment::Route(route.clone()))
                    .iter()
                    .any(|element| element.ref_target.as_deref() == Some(ref_pointer.as_str()));
                if references {
                    identities.push((route.method.as_str().to_owned(), route.path.clone()));
                }
            }
            identities
        }
        TaskKind::Requeue => requeue_payload(task).map_or_else(Vec::new, |payload| {
            payload
                .canonical_task_id
                .as_deref()
                .map_or_else(Vec::new, |canonical| {
                    route_identities_for_task(canonical, tasks_by_id, infos, depth + 1)
                })
        }),
    }
}

/// Probe runs whose matched steps exercised one of `identities`.
pub(crate) fn matching_probe_runs(
    probe_runs: &[ProbeRun],
    identities: &[(String, String)],
) -> Vec<ObservedRun> {
    if identities.is_empty() {
        return Vec::new();
    }
    let mut runs = Vec::new();
    for run in probe_runs {
        let Some(raw) = run.summary_json.as_deref() else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        let ambiguous = value.get("ambiguous_steps").cloned();
        let Ok(summary) = serde_json::from_value::<ProbeRunSummary>(value) else {
            continue;
        };
        let mut steps = Vec::new();
        for step in &summary.steps {
            let name = serde_json::Value::from(step.name.as_str());
            if crate::completeness::is_ambiguous(ambiguous.as_ref(), Some(&name)) {
                continue;
            }
            // A refusal of invalid input does not show that the route works.
            if !step.status_matched || step.negative.is_some() {
                continue;
            }
            let template = step.path_template.split('?').next().unwrap_or_default();
            let step_path = canonical_step_path(template);
            let matched = identities.iter().any(|(method, path)| {
                method.eq_ignore_ascii_case(&step.method)
                    && canonical_stored_path(path) == step_path
                    && path.ends_with('/') == template.ends_with('/')
            });
            if matched {
                steps.push(step.name.clone());
            }
        }
        if !steps.is_empty() {
            steps.sort();
            steps.dedup();
            runs.push(ObservedRun {
                probe_run_id: run.id,
                base_url: run.base_url.clone(),
                started_at: run.started_at.clone(),
                finished_at: run.finished_at.clone(),
                steps,
            });
        }
    }
    runs
}

/// Render an explanation as concise labelled terminal lines.
#[must_use]
pub fn render_human(explanation: &Explanation) -> String {
    let mut out = format!(
        "target: {}\nresolved: {}\n",
        explanation.target,
        if explanation.resolved { "yes" } else { "no" }
    );
    if let Some(task) = &explanation.task {
        out.push_str(&format!(
            "\ntask: {} ({}) {}\n  status: {}\n",
            task.task_id, task.kind, task.target_key, task.status
        ));
        if task.claim_id.is_some() || task.claimed_at.is_some() {
            out.push_str(&format!(
                "  claim: {} claimed at {} lease {}s expires {}\n",
                task.claim_id.as_deref().unwrap_or("-"),
                task.claimed_at.as_deref().unwrap_or("-"),
                task.lease_ttl_secs,
                task.lease_expires_at.as_deref().unwrap_or("-"),
            ));
        }
        let mut provenance = Vec::new();
        if let Some(discovery) = &task.discovery_source {
            provenance.push(format!("discovery {discovery}"));
        }
        if let Some(transport) = &task.transport {
            provenance.push(format!("transport {transport}"));
        }
        if let Some(source_kind) = &task.source_kind {
            provenance.push(format!("source kind {source_kind}"));
        }
        if let Some(reason) = &task.excluded_reason {
            provenance.push(format!("excluded reason {reason}"));
        }
        if !provenance.is_empty() {
            out.push_str(&format!("  {}\n", provenance.join(", ")));
        }
        if let Some(verified_at) = &task.verified_at {
            out.push_str(&format!(
                "  verified: {verified_at} by nasca {} at commit {} ({})\n",
                task.nasca_version.as_deref().unwrap_or("-"),
                task.verified_commit.as_deref().unwrap_or("-"),
                task.verification.as_deref().unwrap_or(VERIFICATION_UNKNOWN),
            ));
        }
        out.push_str(&format!("  kept elements: {}\n", task.kept_elements));
    }

    if !explanation.evidence.is_empty() {
        out.push_str("\nevidence:\n");
        for element in &explanation.evidence {
            out.push_str(&format!(
                "  {} [{}] {} ({})\n",
                element.pointer,
                element.element_kind.as_deref().unwrap_or("-"),
                element.grade,
                element.source_stage,
            ));
            if let Some(citation) = &element.citation {
                out.push_str(&format!(
                    "    citation: {}:{}-{}\n",
                    citation.file, citation.start_line, citation.end_line
                ));
                for line in citation.snippet.lines() {
                    out.push_str(&format!("    | {line}\n"));
                }
            }
            for dependency in &element.depends_on {
                let span = dependency
                    .span()
                    .map(|(start, end)| format!("{start}-{end}"))
                    .unwrap_or_else(|| "-".to_owned());
                out.push_str(&format!(
                    "    depends on: {} {} {}:{}\n",
                    dependency.kind.as_str(),
                    dependency.name.as_deref().unwrap_or("-"),
                    dependency.file,
                    span,
                ));
            }
            if element.dependency_status.as_deref() == Some("unknown") {
                out.push_str(
                    "    dependencies: unknown (task metadata incomplete; an empty set is not proof of none)\n",
                );
            }
            out.push_str(&format!("    verification: {}\n", element.verification));
            for run in &element.observed_runs {
                out.push_str(&format!(
                    "    probe {} {} {} steps: {}\n",
                    run.probe_run_id
                        .map_or_else(|| "-".to_owned(), |id| id.to_string()),
                    run.started_at,
                    run.base_url,
                    run.steps.join(", "),
                ));
            }
        }
    }

    if !explanation.drops.is_empty() {
        out.push_str("\ndrops:\n");
        for drop in &explanation.drops {
            out.push_str(&format!(
                "  {} [{}] {} at {}\n",
                drop.pointer, drop.element_kind, drop.drop_reason, drop.created_at
            ));
            if let Some(citation) = &drop.citation {
                out.push_str(&format!(
                    "    citation: {}:{}-{}\n",
                    citation.file, citation.start_line, citation.end_line
                ));
                for line in citation.snippet.lines() {
                    out.push_str(&format!("    | {line}\n"));
                }
            }
        }
    }

    if !explanation.findings.is_empty() {
        out.push_str("\nfindings:\n");
        for finding in &explanation.findings {
            out.push_str(&format!(
                "  [{}] {} {}",
                finding.source, finding.kind, finding.pointer
            ));
            if let Some(task_id) = &finding.task_id {
                out.push_str(&format!(" (task {task_id})"));
            }
            out.push('\n');
            out.push_str(&format!("    {}\n", finding.detail));
            if finding.expected.is_some() || finding.observed.is_some() {
                out.push_str(&format!(
                    "    expected: {} observed: {}\n",
                    finding.expected.as_deref().unwrap_or("-"),
                    finding.observed.as_deref().unwrap_or("-"),
                ));
            }
        }
    }

    if let Some(row) = &explanation.completeness {
        out.push_str("\ncompleteness:\n");
        out.push_str(&format!(
            "  {} {} {}\n",
            row.subject,
            row.capability,
            row.status.as_str()
        ));
        if let Some(reason) = &row.reason {
            out.push_str(&format!("    reason: {reason}\n"));
        }
        if let Some(pointer) = &row.pointer {
            out.push_str(&format!("    pointer: {pointer}\n"));
        }
    }

    if let Some(requeue) = &explanation.requeue {
        out.push_str("\nrequeue:\n");
        out.push_str(&format!(
            "  {} status={} reason={}\n",
            requeue.task_id, requeue.status, requeue.reason
        ));
        if let Some(canonical) = &requeue.canonical_task_id {
            out.push_str(&format!("    canonical task: {canonical}\n"));
        }
        if requeue.pointer.is_some() || requeue.expected.is_some() || requeue.observed.is_some() {
            out.push_str(&format!(
                "    pointer: {} expected: {} observed: {}\n",
                requeue.pointer.as_deref().unwrap_or("-"),
                requeue.expected.as_deref().unwrap_or("-"),
                requeue.observed.as_deref().unwrap_or("-"),
            ));
        }
        if let Some(status) = requeue.http_status {
            out.push_str(&format!("    http status: {status}\n"));
        }
        if let Some(finding) = &requeue.hygiene_finding {
            out.push_str(&format!("    hygiene finding: {finding}\n"));
        }
        if let Some(reason) = &requeue.dependency_reason {
            out.push_str(&format!("    dependency reason: {reason}\n"));
        }
        if !requeue.chain.is_empty() {
            out.push_str(&format!("    chain: {}\n", requeue.chain.join(" -> ")));
        }
    }

    if !explanation.notes.is_empty() {
        out.push_str("\nnotes:\n");
        for note in &explanation.notes {
            out.push_str(&format!("  - {note}\n"));
        }
    }
    out
}
