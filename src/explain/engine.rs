use super::render::{
    is_observed, matching_probe_runs, route_identities_for_task, source_stage, task_summary,
    verification_state,
};
use super::resolve::{
    build_requeue_explanation, canonicalize_pointer, finding_from_requeue, pointer_matches,
    requeue_payload, resolve_schema_spec, route_keys_and_bases, schema_name_like, schema_names,
    split_route_key, suggest_targets, task_prefixes, unique_completeness_subject,
    unique_task_for_pointer,
};
use super::types::{
    DropExplanation, ElementExplanation, ExplainInputs, ExplainQuery, Explanation, FragmentInfo,
    KeptRow, VERIFICATION_STALE,
};
use crate::app::FragmentEvidence;
use crate::completeness::CompletenessRow;
use crate::core::evidence::ElementKind;
use crate::core::fragment::{Citation, DraftFragment};
use crate::io::pointer::{route_pointer, stored_spellings};
use crate::io::store::{Task, TaskKind};
use std::collections::{BTreeMap, BTreeSet};

/// Explain one target from stored state.
///
/// Pure derivation: no I/O, no source reads, no store writes. Deterministic
/// for identical inputs.
#[must_use]
pub fn explain(query: &ExplainQuery, inputs: &ExplainInputs<'_>) -> Explanation {
    let target = query.target.trim();
    let mut explanation = Explanation::new(target);
    let pin = inputs
        .meta
        .map(|meta| meta.git_commit.as_str())
        .unwrap_or("");

    // Parse every stored fragment once. Malformed rows are reported only when
    // the resolved target touches them.
    let mut infos = Vec::new();
    let mut malformed: Vec<(String, String)> = Vec::new();
    for row in inputs.fragments {
        let evidence = serde_json::from_str::<FragmentEvidence>(&row.evidence_json);
        let draft = serde_json::from_str::<DraftFragment>(&row.fragment_json);
        let (evidence, draft) = match (evidence, draft) {
            (Ok(evidence), Ok(draft)) => (Some(evidence), Some(draft)),
            (evidence, draft) => {
                let mut reasons = Vec::new();
                if let Err(err) = &evidence {
                    reasons.push(format!("evidence_json: {err}"));
                }
                if let Err(err) = &draft {
                    reasons.push(format!("fragment_json: {err}"));
                }
                malformed.push((row.task_id.clone(), reasons.join("; ")));
                (evidence.ok(), draft.ok())
            }
        };
        infos.push(FragmentInfo {
            task_id: row.task_id.clone(),
            verified_commit: row.verified_commit.clone(),
            verified_at: row.verified_at.clone(),
            nasca_version: row.nasca_version.clone(),
            verification: verification_state(&row.verified_commit, pin).to_owned(),
            draft,
            evidence,
        });
    }
    let tasks_by_id: BTreeMap<&str, &Task> = inputs
        .tasks
        .iter()
        .map(|task| (task.id.as_str(), task))
        .collect();

    // ---- target resolution -------------------------------------------------
    let route_bases = route_keys_and_bases(inputs.tasks, &infos);
    let schema_names = schema_names(inputs.tasks, &infos);
    let mut prefixes: Vec<String> = Vec::new();
    let mut explicit_tasks: BTreeSet<String> = BTreeSet::new();
    let mut parsed_as_route = false;

    if let Some(task) = inputs.tasks.iter().find(|task| task.id == target) {
        explicit_tasks.insert(task.id.clone());
        prefixes.extend(task_prefixes(task));
    }

    if let Some((method, path)) = split_route_key(target) {
        parsed_as_route = true;
        let key = format!("{} {}", method.as_str(), path);
        if let Some(task) = inputs.tasks.iter().find(|task| {
            task.kind == TaskKind::Route
                && task
                    .target_key
                    .split_once(' ')
                    .is_some_and(|(stored_method, stored_path)| {
                        stored_method.eq_ignore_ascii_case(method.as_str()) && stored_path == path
                    })
        }) {
            explicit_tasks.insert(task.id.clone());
            prefixes.extend(task_prefixes(task));
        }
        let pointer = route_pointer(method.as_str(), &path);
        prefixes.extend(stored_spellings(
            &pointer,
            route_bases.keys().map(String::as_str),
        ));
        prefixes.push(pointer);
        // A route key also selects a requeue row naming the same target.
        for task in inputs
            .tasks
            .iter()
            .filter(|task| task.kind == TaskKind::Requeue)
        {
            if requeue_payload(task).is_some_and(|payload| payload.target_key == key) {
                explicit_tasks.insert(task.id.clone());
            }
        }
    }

    if !parsed_as_route {
        let schema_spec = target
            .strip_prefix("schema ")
            .map(str::trim)
            .or_else(|| schema_name_like(target, &schema_names).then_some(target));
        if let Some(spec) = schema_spec
            && let Some((name, schema_prefixes)) = resolve_schema_spec(spec, &schema_names)
        {
            prefixes.extend(schema_prefixes);
            // Only an exact schema-name target selects the whole task; a
            // property target stays narrowed to its pointer subtree.
            if spec == name {
                for task in inputs
                    .tasks
                    .iter()
                    .filter(|task| task.kind == TaskKind::Schema && task.target_key == name)
                {
                    explicit_tasks.insert(task.id.clone());
                }
            }
        }
    }

    if target.starts_with('/') {
        prefixes.push(canonicalize_pointer(target, &route_bases));
        prefixes.extend(stored_spellings(
            target,
            route_bases.keys().map(String::as_str),
        ));
    }

    // Union all prefixes, preserving first-seen order.
    let mut seen = BTreeSet::new();
    prefixes.retain(|prefix| seen.insert(prefix.clone()));

    let matches_prefix = |pointer: &str| {
        prefixes
            .iter()
            .any(|prefix| pointer_matches(pointer, prefix))
    };
    let matches_task = |task_id: &str| explicit_tasks.contains(task_id);

    // ---- evidence ----------------------------------------------------------
    let mut kept: Vec<KeptRow<'_>> = Vec::new();
    for info in &infos {
        let Some(stored) = info.evidence.as_ref() else {
            continue;
        };
        for record in &stored.kept {
            kept.push(KeptRow {
                task_id: info.task_id.as_str(),
                record,
                verification: info.verification.as_str(),
            });
        }
    }

    let mut evidence = Vec::new();
    for row in &kept {
        let kind = ElementKind::parse(&row.record.element_kind);
        if let Some(filter) = query.element_kind
            && kind != Some(filter)
        {
            continue;
        }
        if !matches_prefix(&row.record.pointer) && !matches_task(row.task_id) {
            continue;
        }
        let identity_task = row.task_id.to_owned();
        let observed_runs = if is_observed(&row.record.evidence) {
            let identities = route_identities_for_task(&identity_task, &tasks_by_id, &infos, 0);
            matching_probe_runs(inputs.probe_runs, &identities)
        } else {
            Vec::new()
        };
        if is_observed(&row.record.evidence) && observed_runs.is_empty() {
            explanation.push_note(format!(
                "observed evidence for {identity_task} cannot be attributed to a stored probe run"
            ));
        }
        evidence.push(ElementExplanation {
            task_id: row.task_id.to_owned(),
            pointer: row.record.pointer.clone(),
            element_kind: Some(row.record.element_kind.clone()),
            grade: row.record.evidence.clone(),
            citation: row.record.citation.clone(),
            depends_on: row.record.depends_on.clone(),
            dependency_status: Some(row.record.dependency_state().as_str().to_owned()),
            source_stage: source_stage(&row.record.evidence).to_owned(),
            observed_runs,
            verification: row.verification.to_owned(),
        });
    }
    evidence.sort_by(|left, right| {
        left.pointer
            .cmp(&right.pointer)
            .then_with(|| left.task_id.cmp(&right.task_id))
    });

    // ---- drops -------------------------------------------------------------
    let mut drops = Vec::new();
    for drop in inputs.drops {
        if let Some(filter) = query.element_kind
            && ElementKind::parse(&drop.element_kind) != Some(filter)
        {
            continue;
        }
        if !matches_prefix(&drop.pointer) && !matches_task(&drop.task_id) {
            continue;
        }
        let citation = serde_json::from_str::<Option<Citation>>(&drop.citation_json)
            .ok()
            .flatten();
        drops.push(DropExplanation {
            task_id: drop.task_id.clone(),
            drop_id: drop.id,
            pointer: drop.pointer.clone(),
            element_kind: drop.element_kind.clone(),
            drop_reason: drop.drop_reason.clone(),
            citation,
            created_at: drop.created_at.clone(),
        });
    }
    drops.sort_by(|left, right| {
        left.pointer
            .cmp(&right.pointer)
            .then_with(|| left.drop_id.cmp(&right.drop_id))
    });

    // ---- requeues ----------------------------------------------------------
    // Requeue rows are the stored record of hygiene/semantic/type findings and
    // probe mismatches; explain never re-derives them from source.
    let matching_requeues: Vec<&Task> = inputs
        .tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Requeue)
        .filter(|task| {
            explicit_tasks.contains(&task.id)
                || requeue_payload(task).is_some_and(|payload| {
                    payload
                        .canonical_task_id
                        .as_deref()
                        .is_some_and(|canonical| explicit_tasks.contains(canonical))
                        || payload.pointer.as_deref().is_some_and(matches_prefix)
                        || (!parsed_as_route
                            && !target.starts_with('/')
                            && (payload.target_key == target
                                || payload.pointer.as_deref() == Some(target)))
                })
        })
        .collect();

    // ---- findings ----------------------------------------------------------
    // Only findings persisted in requeue payloads are reported: the source
    // tree is never inspected.
    let mut findings = Vec::new();
    for task in &matching_requeues {
        // A completed/excluded requeue is no longer an open finding; its
        // outcome stays visible in the requeue provenance section.
        if matches!(task.status.as_str(), "done" | "excluded") {
            continue;
        }
        let Some(payload) = requeue_payload(task) else {
            continue;
        };
        if let Some(filter) = query.element_kind {
            let kind = payload.element_kind.as_deref().and_then(ElementKind::parse);
            if kind != Some(filter) {
                continue;
            }
        }
        if let Some(finding) = finding_from_requeue(task, &payload) {
            findings.push(finding);
        }
    }
    findings.sort_by(|left, right| {
        left.pointer
            .cmp(&right.pointer)
            .then_with(|| left.source.cmp(&right.source))
            .then_with(|| left.kind.cmp(&right.kind))
            .then_with(|| left.task_id.cmp(&right.task_id))
    });
    findings.dedup();

    // ---- completeness ------------------------------------------------------
    let matching_rows: Vec<&CompletenessRow> = inputs
        .completeness
        .rows
        .iter()
        .filter(|row| {
            row.workspace_pointer().is_some_and(matches_prefix) || matches_task(&row.subject)
        })
        .collect();
    if let Some(row) = matching_rows.first() {
        explanation.completeness = Some((*row).clone());
    }
    if matching_rows.len() > 1 {
        explanation.push_note(format!(
            "{} completeness rows match; showing {} {}",
            matching_rows.len(),
            matching_rows[0].subject,
            matching_rows[0].capability
        ));
    }

    // ---- requeue provenance ------------------------------------------------
    if let Some(task) = matching_requeues.first()
        && let Some(payload) = requeue_payload(task)
    {
        explanation.requeue = Some(build_requeue_explanation(task, payload, inputs.tasks));
    }

    explanation.evidence = evidence;
    explanation.drops = drops;
    explanation.findings = findings;

    // ---- task summary ------------------------------------------------------
    // A requeue task is the owner only when it was the explicit target;
    // otherwise the canonical task owning the evidence/drops/findings wins and
    // the requeue stays in its own section.
    let explicit_requeue = explicit_tasks
        .iter()
        .find(|id| {
            tasks_by_id
                .get(id.as_str())
                .is_some_and(|task| task.kind == TaskKind::Requeue)
        })
        .cloned();
    let explicit_canonical = explicit_tasks
        .iter()
        .find(|id| {
            tasks_by_id
                .get(id.as_str())
                .is_some_and(|task| task.kind != TaskKind::Requeue)
        })
        .cloned();
    let owner_task_id = if explicit_canonical.is_none() && explicit_requeue.is_some() {
        explicit_requeue
    } else {
        explicit_canonical
            .or_else(|| {
                explanation
                    .evidence
                    .first()
                    .map(|element| element.task_id.clone())
            })
            .or_else(|| explanation.drops.first().map(|drop| drop.task_id.clone()))
            .or_else(|| {
                explanation
                    .findings
                    .first()
                    .and_then(|finding| finding.task_id.clone())
            })
            .or_else(|| unique_completeness_subject(&matching_rows, &tasks_by_id))
            .or_else(|| {
                if target.starts_with('/') {
                    unique_task_for_pointer(inputs.tasks, target).map(|task| task.id.clone())
                } else {
                    None
                }
            })
    };
    if let Some(task_id) = &owner_task_id
        && let Some(task) = tasks_by_id.get(task_id.as_str())
    {
        let info = infos.iter().find(|info| &info.task_id == task_id);
        explanation.task = Some(task_summary(task, info, pin));
        // A property/pointer target may not match a completeness row by
        // pointer; fall back to the owning task's rows.
        if explanation.completeness.is_none() {
            explanation.completeness = inputs
                .completeness
                .rows
                .iter()
                .find(|row| &row.subject == task_id)
                .cloned();
        }
    }

    // ---- notes -------------------------------------------------------------
    if let Some(filter) = query.element_kind {
        explanation.push_note(format!(
            "element kind filter: {} (evidence, drops, and semantic findings only)",
            filter.as_str()
        ));
    }
    if let Some(task) = explanation.task.clone() {
        if task.kind == TaskKind::Requeue.as_str() {
            let reworked = explanation
                .requeue
                .as_ref()
                .and_then(|requeue| requeue.canonical_task_id.as_deref())
                .unwrap_or("the affected task");
            match task.status.as_str() {
                "pending" => explanation.push_note(format!(
                    "requeue task is pending: claim it with `nasca next --kind requeue` to rework {reworked}"
                )),
                "claimed" => explanation.push_note(format!(
                    "requeue task is claimed under {} until {}",
                    task.claim_id.as_deref().unwrap_or("(unknown claim)"),
                    task.lease_expires_at.as_deref().unwrap_or("(unknown expiry)"),
                )),
                "excluded" => explanation.push_note(
                    "requeue task is excluded: it will not be worked",
                ),
                _ => {}
            }
        } else {
            match task.status.as_str() {
                "pending" => explanation.push_note(
                    "task is pending: no fragment has been submitted yet (claim it with `nasca next`)",
                ),
                "claimed" => explanation.push_note(format!(
                    "task is claimed under {} until {}: resubmit under the same claim id, or wait for reclaim",
                    task.claim_id.as_deref().unwrap_or("(unknown claim)"),
                    task.lease_expires_at.as_deref().unwrap_or("(unknown expiry)"),
                )),
                "excluded" => explanation.push_note(format!(
                    "task is excluded ({}): it will not be worked",
                    task.excluded_reason.as_deref().unwrap_or("unknown reason")
                )),
                _ => {}
            }
        }
        if task.verification.as_deref() == Some(VERIFICATION_STALE) {
            explanation.push_note(format!(
                "stored fragment was verified at commit {} but the workspace is pinned at {}; citations may be stale (run `nasca verify`)",
                task.verified_commit.as_deref().unwrap_or(""),
                pin,
            ));
        }
    }
    if !explanation.drops.is_empty() {
        explanation.push_note(
            "dropped elements are not assembled: fix the citation against real source and resubmit under the same claim id",
        );
    }
    let requeue_is_owner = explanation.task.as_ref().is_some_and(|task| {
        explanation
            .requeue
            .as_ref()
            .is_some_and(|requeue| task.task_id == requeue.task_id)
    });
    if !requeue_is_owner && let Some(requeue) = explanation.requeue.as_ref() {
        let action = match requeue.status.as_str() {
            "pending" => "claim it with `nasca next --kind requeue`".to_owned(),
            "claimed" => "it is currently claimed".to_owned(),
            "done" => "it was completed".to_owned(),
            "excluded" => "it is excluded".to_owned(),
            other => format!("it is {other}"),
        };
        explanation.push_note(format!(
            "requeue {} reopens {}: {action}",
            requeue.task_id,
            requeue
                .canonical_task_id
                .as_deref()
                .unwrap_or("(unknown task)"),
        ));
    }
    for (task_id, reason) in &malformed {
        if explanation
            .task
            .as_ref()
            .is_some_and(|task| &task.task_id == task_id)
            || explanation
                .evidence
                .iter()
                .any(|element| &element.task_id == task_id)
        {
            explanation.push_note(format!(
                "stored fragment for {task_id} could not be parsed: {reason}"
            ));
        }
    }

    explanation.resolved = !explicit_tasks.is_empty()
        || !explanation.evidence.is_empty()
        || !explanation.drops.is_empty()
        || !explanation.findings.is_empty()
        || explanation.completeness.is_some()
        || explanation.requeue.is_some();

    if !explanation.resolved {
        let suggestions = suggest_targets(target, inputs.tasks, &infos);
        if suggestions.is_empty() {
            explanation.push_note("no stored task, element, drop, or finding matches this target");
        } else {
            explanation.push_note(format!("did you mean: {}", suggestions.join(", ")));
        }
    }

    explanation
}
