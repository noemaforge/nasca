use super::assemble::{
    AssembleCounts, AssembleResult, KeptElementRecord, ObservedReset, StaleCitation,
};
use super::check::requeue_task_ids_for;
use super::error::AppError;
use super::payload_types::RequeuePayload;
use super::probe_evidence::parse_evidence;
use super::prune::prune_fragment_to_kept;
use super::reverify::{ReverifyContext, ReverifyReport, RowReverifyOutcome, reverify_rows};
use super::task_builders::{TaskPayload, schema_index_from_verified_fragments};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::completeness::CompletenessSummary;
use crate::core::evidence::ElementKind;
use crate::core::fragment::{DraftFragment, ParameterLocation, RouteFragment, SchemaFragment};
use crate::core::path_template::{
    ConstraintKind, PathTemplate, is_plausible_regex, normalize_path_template,
};
use crate::examples::ExamplesReport;
use crate::io::citation_reader::citation_to_json_string;
use crate::io::openapi_emit::PointerEvidence;
use crate::io::pointer::{
    append_token, is_static_fallback_route, route_fragment_pointer, route_pointer,
};
use crate::io::store::{
    CapturedExample, DropRecord, Meta, Store, StoreError, StoreTx, Task, TaskKind, VerifiedFragment,
};
use crate::io::vimanam::HygieneFinding;
use crate::path_parameters::{
    FINDING_DUPLICATE_PATH_TEMPLATE, FINDING_UNSUPPORTED_PATH_TEMPLATE, PathParameterIssue,
    check_path_parameters,
};

/// Snapshot of the stored rows and workspace metadata that an assembly pass
/// re-verified, paired with its verification decisions.
///
/// The snapshot fingerprints (full row contents including `updated_at` and
/// `evidence_json`, plus the row set and `meta`) are compared inside the short
/// `IMMEDIATE` apply transaction. Any mismatch aborts before mutating anything
/// so concurrent submits/probes/assemblies are never overwritten.
pub(super) struct AssemblyPlan {
    pub(super) snapshot_rows: Vec<VerifiedFragment>,
    pub(super) snapshot_meta: Option<Meta>,
    pub(super) snapshot_captured: Vec<CapturedExample>,
    pub(super) report: ReverifyReport,
}

/// Compute an assembly plan entirely outside the write lock: snapshot rows and
/// metadata, precompute git changed-file sets/anchor rules/CitationReader, and
/// re-verify every row (including relocation decisions).
pub(super) fn plan_assembly(store: &Store, repo_root: &Path) -> Result<AssemblyPlan, AppError> {
    let rows = store.list_verified_fragments()?;
    let captured = store.list_captured_examples()?;
    let meta = store.get_meta()?;
    let schema_index = schema_index_from_verified_fragments(&rows);
    let context = ReverifyContext::new(repo_root, &rows)?;
    let report = reverify_rows(
        rows.clone(),
        &mut |task_id| store.get_task(task_id),
        &context,
        &schema_index,
    )?;
    Ok(AssemblyPlan {
        snapshot_rows: rows,
        snapshot_meta: meta,
        snapshot_captured: captured,
        report,
    })
}

/// Result of applying an assembly plan inside its short transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ApplyAssemblyOutcome {
    /// Snapshot still matched and mutations (if any) were applied.
    Applied,
    /// A fragment row (or row set) or workspace metadata changed after the
    /// snapshot; no mutations were applied.
    Conflict,
}

/// Whether the current rows still match the re-verified snapshot fingerprint.
pub(super) fn assembly_rows_unchanged(
    snapshot: &[VerifiedFragment],
    current: &[VerifiedFragment],
) -> bool {
    snapshot.len() == current.len()
        && snapshot.iter().zip(current).all(|(before, after)| {
            before.task_id == after.task_id
                && before.kind == after.kind
                && before.target_key == after.target_key
                && before.fragment_json == after.fragment_json
                && before.evidence_json == after.evidence_json
                && before.kept_element_count == after.kept_element_count
                && before.updated_at == after.updated_at
                && before.verified_commit == after.verified_commit
                && before.nasca_version == after.nasca_version
                && before.verified_at == after.verified_at
        })
}

/// Apply an assembly plan inside the caller's `IMMEDIATE` transaction.
///
/// This function is deliberately database-only: it re-reads the current
/// fragment rows and `meta`, checks the snapshot fingerprint, and applies
/// precomputed row updates, drops, and requeues only when nothing changed.
/// No `git` subprocess, source-file read, output staging, or output restore
/// runs while the write lock is held.
pub(super) fn apply_assembly_plan_tx(
    tx: &mut StoreTx<'_>,
    plan: &AssemblyPlan,
    timestamp: &str,
) -> Result<ApplyAssemblyOutcome, StoreError> {
    let current_rows = tx.list_verified_fragments()?;
    let current_meta = tx.get_meta()?;
    if current_meta != plan.snapshot_meta
        || tx.list_captured_examples()? != plan.snapshot_captured
        || !assembly_rows_unchanged(&plan.snapshot_rows, &current_rows)
    {
        return Ok(ApplyAssemblyOutcome::Conflict);
    }
    if plan.report.rows.iter().any(|outcome| outcome.changed) {
        apply_verification_mutations_tx(tx, &plan.report.rows, timestamp)?;
    }
    Ok(ApplyAssemblyOutcome::Applied)
}

/// Apply verification-driven row updates, drops, and requeues inside the
/// caller's transaction.
pub(super) fn apply_verification_mutations_tx(
    tx: &mut StoreTx<'_>,
    outcomes: &[RowReverifyOutcome],
    timestamp: &str,
) -> Result<(), StoreError> {
    for outcome in outcomes {
        if outcome.changed {
            let mut row = outcome.row.clone();
            row.evidence_json = serde_json::to_string(&outcome.evidence).map_err(|err| {
                StoreError::InvalidValue(format!(
                    "failed to serialize evidence_json for task {:?}: {err}",
                    row.task_id
                ))
            })?;
            row.kept_element_count = outcome.evidence.kept.len();
            row.updated_at = timestamp.to_owned();
            tx.upsert_verified_fragment(&row)?;
        }
        for stale in &outcome.stale {
            let citation_json = match &stale.citation {
                Some(citation) => citation_to_json_string(citation),
                None => "null".to_owned(),
            };
            let drop_record = DropRecord::new(
                outcome.row.task_id.clone(),
                stale.element_kind.clone(),
                stale.pointer.clone(),
                stale.drop_reason.clone(),
                citation_json,
                timestamp.to_owned(),
            );
            tx.append_drop(&drop_record)?;
        }
        if let Some(stale) = outcome.stale.first() {
            let requeue_task_id = format!("requeue:{}", outcome.row.target_key);
            let mut payload = RequeuePayload::new(
                requeue_task_id.clone(),
                outcome.row.target_key.clone(),
                stale.drop_reason.clone(),
            );
            payload.pointer = Some(stale.pointer.clone());
            payload.element_kind = Some(stale.element_kind.clone());
            payload.expected = stale.old_snippet.clone();
            payload.observed = stale.new_snippet.clone();
            payload.dependency_reason = stale.dependency_reason.clone();
            payload.canonical_task_id = Some(outcome.row.task_id.clone());
            payload.canonical_kind =
                outcome
                    .row
                    .task_id
                    .split_once(':')
                    .and_then(|(prefix, _)| match prefix {
                        "route" => Some(TaskKind::Route.as_str().to_owned()),
                        "schema" => Some(TaskKind::Schema.as_str().to_owned()),
                        _ => None,
                    });
            let mut discovery_source = None;
            let mut transport = None;
            if let Some(canonical) = tx.get_task(&outcome.row.task_id)? {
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
            let payload_json = TaskPayload::Requeue(payload)
                .to_json()
                .map_err(|err| StoreError::InvalidValue(err.to_string()))?;
            let mut task = Task::pending(
                requeue_task_id,
                TaskKind::Requeue,
                outcome.row.target_key.clone(),
            );
            task.transport = transport;
            task.discovery_source = discovery_source;
            task.payload_json = Some(payload_json);
            tx.enqueue_requeue_task(&task)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub(super) struct RouteParameterRemap {
    pub(super) old_to_new: BTreeMap<usize, usize>,
    pub(super) security_old_to_new: BTreeMap<usize, usize>,
}

impl RouteParameterRemap {
    pub(super) fn from_kept(route: &RouteFragment, kept: &BTreeSet<String>) -> Self {
        let base = route_fragment_pointer(route);
        let params_base = append_token(&base, "parameters");
        let mut old_to_new = BTreeMap::new();
        let mut next = 0usize;
        for old_index in 0..route.parameters.len() {
            let pointer = append_token(&params_base, &old_index.to_string());
            if kept.contains(&pointer) {
                old_to_new.insert(old_index, next);
                next += 1;
            }
        }
        let mut security_old_to_new = BTreeMap::new();
        let all_sec = route.all_security();
        if all_sec.len() > 1 {
            let sec_base = append_token(&base, "security");
            let mut next_sec = 0usize;
            for old_index in 0..all_sec.len() {
                let pointer = append_token(&sec_base, &old_index.to_string());
                if kept.contains(&pointer) {
                    security_old_to_new.insert(old_index, next_sec);
                    next_sec += 1;
                }
            }
        }
        Self {
            old_to_new,
            security_old_to_new,
        }
    }

    pub(super) fn new_index(&self, old_index: usize) -> Option<usize> {
        self.old_to_new.get(&old_index).copied()
    }

    pub(super) fn security_new_index(&self, old_index: usize) -> Option<usize> {
        self.security_old_to_new.get(&old_index).copied()
    }

    fn old_index(&self, new_index: usize) -> Option<usize> {
        self.old_to_new
            .iter()
            .find_map(|(old_index, candidate)| (*candidate == new_index).then_some(*old_index))
    }

    fn security_old_index(&self, new_index: usize) -> Option<usize> {
        self.security_old_to_new
            .iter()
            .find_map(|(old_index, candidate)| (*candidate == new_index).then_some(*old_index))
    }

    pub(super) fn remap_pointer(&self, base: &str, pointer: &str) -> String {
        let param_prefix = format!("{}/", append_token(base, "parameters"));
        if let Some(rest) = pointer.strip_prefix(&param_prefix) {
            let (old_token, suffix) = match rest.split_once('/') {
                Some((old, suffix)) => (old, Some(suffix)),
                None => (rest, None),
            };
            let Ok(old_index) = old_token.parse::<usize>() else {
                return pointer.to_owned();
            };
            let Some(new_index) = self.new_index(old_index) else {
                return pointer.to_owned();
            };
            let mut remapped =
                append_token(&append_token(base, "parameters"), &new_index.to_string());
            if let Some(suffix) = suffix {
                remapped.push('/');
                remapped.push_str(suffix);
            }
            return remapped;
        }
        if !self.security_old_to_new.is_empty() {
            let sec_base = append_token(base, "security");
            let sec_prefix = format!("{sec_base}/");
            if let Some(old_token) = pointer.strip_prefix(&sec_prefix)
                && let Ok(old_index) = old_token.parse::<usize>()
                && let Some(new_index) = self.security_new_index(old_index)
            {
                return if self.security_old_to_new.len() == 1 {
                    sec_base
                } else {
                    append_token(&sec_base, &new_index.to_string())
                };
            }
        }
        pointer.to_owned()
    }

    /// Map a compacted parameter/security pointer back to the stored draft's
    /// original index before writing evidence updates back to the row.
    pub(super) fn unmap_pointer(&self, base: &str, pointer: &str) -> String {
        let param_prefix = format!("{}/", append_token(base, "parameters"));
        if let Some(rest) = pointer.strip_prefix(&param_prefix) {
            let (new_token, suffix) = match rest.split_once('/') {
                Some((new, suffix)) => (new, Some(suffix)),
                None => (rest, None),
            };
            let Ok(new_index) = new_token.parse::<usize>() else {
                return pointer.to_owned();
            };
            let Some(old_index) = self.old_index(new_index) else {
                return pointer.to_owned();
            };
            let mut unmapped =
                append_token(&append_token(base, "parameters"), &old_index.to_string());
            if let Some(suffix) = suffix {
                unmapped.push('/');
                unmapped.push_str(suffix);
            }
            return unmapped;
        }
        if !self.security_old_to_new.is_empty() {
            let sec_base = append_token(base, "security");
            if self.security_old_to_new.len() == 1 && pointer == sec_base {
                if let Some(old_index) = self.security_old_index(0) {
                    return append_token(&sec_base, &old_index.to_string());
                }
            } else if let Some(new_token) = pointer.strip_prefix(&format!("{sec_base}/"))
                && let Ok(new_index) = new_token.parse::<usize>()
                && let Some(old_index) = self.security_old_index(new_index)
            {
                return append_token(&sec_base, &old_index.to_string());
            }
        }
        pointer.to_owned()
    }

    pub(super) fn remap_kept_records(&self, base: &str, kept: &mut [KeptElementRecord]) {
        for record in kept {
            record.pointer = self.remap_pointer(base, &record.pointer);
        }
    }
}

/// Result of building assembled output strings before writing them.
pub(super) struct PreparedAssembly {
    pub(super) openapi_path: PathBuf,
    pub(super) evidence_path: PathBuf,
    pub(super) yaml: String,
    pub(super) evidence_json: String,
    pub(super) title: String,
    pub(super) api_version: String,
    pub(super) servers: Vec<String>,
    pub(super) paths: usize,
    pub(super) routes: usize,
    pub(super) schemas: usize,
    pub(super) counts: AssembleCounts,
    pub(super) stale: Vec<StaleCitation>,
    pub(super) observed_resets: Vec<ObservedReset>,
    pub(super) requeued_tasks: Vec<String>,
    pub(super) requeue_task_ids: Vec<String>,
    /// Path-template findings whose routes were skipped (and requeued).
    pub(super) path_findings: Vec<HygieneFinding>,
    pub(super) examples: Option<ExamplesReport>,
}

impl PreparedAssembly {
    pub(super) fn into_result(self, completeness: CompletenessSummary) -> AssembleResult {
        let path_requeue_task_ids = requeue_task_ids_for(&self.path_findings);
        AssembleResult {
            openapi_path: self.openapi_path,
            evidence_path: self.evidence_path,
            yaml: self.yaml,
            evidence_json: self.evidence_json,
            title: self.title,
            api_version: self.api_version,
            servers: self.servers,
            paths: self.paths,
            routes: self.routes,
            schemas: self.schemas,
            counts: self.counts,
            stale: self.stale,
            observed_resets: self.observed_resets,
            requeued_tasks: self.requeued_tasks,
            requeue_task_ids: self.requeue_task_ids,
            path_findings: self.path_findings,
            path_requeue_task_ids,
            completeness,
            examples: self.examples,
        }
    }
}

/// Effective kept-pointer-pruned fragments and pointer evidence from one
/// re-verification report.
pub(super) struct EffectiveFragments {
    pub(super) schemas: Vec<SchemaFragment>,
    pub(super) routes: Vec<RouteFragment>,
    pub(super) evidence: Vec<PointerEvidence>,
    /// Path-template findings for routes that could not be emitted (they are
    /// skipped and requeued, never written as an invalid path/parameter pair).
    pub(super) path_findings: Vec<HygieneFinding>,
}

/// Normalize one stored route to its OpenAPI path template and remap its kept
/// element pointers from the raw base to the normalized base.
///
/// Returns `None` (with a finding) when the path uses a framework form OpenAPI
/// cannot express faithfully. Static-fallback routes are exempt: they emit
/// under `x-static-fallback`, not `paths`, and keep their canonical `/*`.
pub(super) fn normalize_stored_route(
    route: &RouteFragment,
    kept: &mut [KeptElementRecord],
) -> (Option<RouteFragment>, Vec<HygieneFinding>) {
    if is_static_fallback_route(route) {
        return (Some(route.clone()), Vec::new());
    }
    let template = normalize_path_template(&route.path);
    if !template.is_expressible() {
        return (
            None,
            vec![unsupported_path_template_finding(
                route,
                &template,
                &route.task_id,
                &route.target_key(),
            )],
        );
    }
    let raw_base = route_fragment_pointer(route);
    let mut normalized = route.clone();
    normalized.path = template.path.clone();
    // The emitted fragment answers the normalized operation; validation ties
    // `task_id` to `METHOD path`, while the canonical task row (and every
    // requeue finding) keeps the raw spelling.
    normalized.task_id = normalized.expected_task_id();
    // OpenAPI requires `required: true` for every `in: path` parameter; a
    // drafted `required: false` is coerced rather than flagged. A recorded
    // source constraint fills a missing parameter schema pattern.
    for parameter in &mut normalized.parameters {
        if parameter.location == ParameterLocation::Path {
            parameter.required = true;
            if parameter.pattern.is_none()
                && template.constraint_kind(&parameter.name) == Some(ConstraintKind::Regex)
                && let Some(constraint) = template.constraints.get(&parameter.name)
                && is_plausible_regex(constraint)
            {
                // Anchor the source regex to the whole parameter value; the
                // converter metadata (`<int:id>`) is never used as a pattern.
                parameter.pattern = Some(format!("^(?:{constraint})$"));
            }
        }
    }
    let normalized_base = route_fragment_pointer(&normalized);
    if normalized_base != raw_base {
        remap_kept_base(kept, &raw_base, &normalized_base);
    }
    (Some(normalized), Vec::new())
}

/// Remap every kept pointer under `old_base` to the same suffix under
/// `new_base`.
fn remap_kept_base(kept: &mut [KeptElementRecord], old_base: &str, new_base: &str) {
    for record in kept {
        let Some(suffix) = record.pointer.strip_prefix(old_base) else {
            continue;
        };
        if suffix.is_empty() || suffix.starts_with('/') {
            record.pointer = format!("{new_base}{suffix}");
        }
    }
}

/// Hygiene finding for an unexpressible path template.
fn unsupported_path_template_finding(
    route: &RouteFragment,
    template: &PathTemplate,
    task_id: &str,
    target_key: &str,
) -> HygieneFinding {
    let pointer = route_fragment_pointer(route);
    let observed = template
        .unsupported
        .iter()
        .map(|issue| format!("{} ({})", issue.form, issue.reason))
        .collect::<Vec<_>>()
        .join(", ");
    let kind = FINDING_UNSUPPORTED_PATH_TEMPLATE;
    HygieneFinding {
        kind: kind.to_owned(),
        target_key: target_key.to_owned(),
        dedup_key: format!("{kind}|{task_id}|{pointer}"),
        task_id: task_id.to_owned(),
        pointer,
        element_kind: ElementKind::Operation.as_str().to_owned(),
        detail: format!(
            "route path {:?} uses forms OpenAPI cannot express: {observed}",
            route.path
        ),
        expected: Some("OpenAPI path template".to_owned()),
        observed: Some(observed),
    }
}

/// Hygiene findings for path-template/parameter mismatches, one per issue
/// kind so a requeue payload names every affected parameter.
///
/// The findings keep the canonical (raw-spelling) task id and target key so
/// their `requeue:<target_key>` task matches the stored route task, and their
/// pointer is the stored fragment's raw operation base (the element the agent
/// edits).
pub(super) fn path_parameter_findings(
    route: &RouteFragment,
    issues: &[PathParameterIssue],
    task_id: &str,
    target_key: &str,
) -> Vec<HygieneFinding> {
    let pointer = target_key.split_once(' ').map_or_else(
        || route_fragment_pointer(route),
        |(method, path)| route_pointer(method, path),
    );
    let mut grouped: BTreeMap<&'static str, Vec<&PathParameterIssue>> = BTreeMap::new();
    for issue in issues {
        grouped
            .entry(issue.kind.finding_kind())
            .or_default()
            .push(issue);
    }
    grouped
        .into_iter()
        .map(|(kind, group)| {
            let names: Vec<&str> = group.iter().map(|issue| issue.parameter.as_str()).collect();
            let detail = group
                .iter()
                .map(|issue| issue.detail())
                .collect::<Vec<_>>()
                .join("; ");
            let observed = format!("{}: {}", group[0].observed(), names.join(", "));
            HygieneFinding {
                kind: kind.to_owned(),
                target_key: target_key.to_owned(),
                dedup_key: format!("{kind}|{task_id}|{pointer}"),
                task_id: task_id.to_owned(),
                pointer: pointer.clone(),
                element_kind: ElementKind::Param.as_str().to_owned(),
                detail,
                expected: Some(
                    "exactly one matching in: path parameter per template variable".to_owned(),
                ),
                observed: Some(observed),
            }
        })
        .collect()
}

/// Hygiene finding for two or more stored routes that normalize to the same
/// OpenAPI operation (`METHOD /users/{id}`).
fn duplicate_path_template_finding(
    route: &RouteFragment,
    task_id: &str,
    target_key: &str,
    colliding: &[String],
) -> HygieneFinding {
    let kind = FINDING_DUPLICATE_PATH_TEMPLATE;
    let pointer = target_key.split_once(' ').map_or_else(
        || route_pointer(route.method.as_str(), &route.path),
        |(method, path)| route_pointer(method, path),
    );
    let observed = format!("colliding routes: {}", colliding.join(", "));
    HygieneFinding {
        kind: kind.to_owned(),
        target_key: target_key.to_owned(),
        dedup_key: format!("{kind}|{task_id}|{pointer}"),
        task_id: task_id.to_owned(),
        pointer,
        element_kind: ElementKind::Operation.as_str().to_owned(),
        detail: format!(
            "{} {} normalizes to the same OpenAPI operation as another stored route; \
             only one can be emitted",
            route.method.as_str(),
            route.path
        ),
        expected: Some("one operation per METHOD and normalized path".to_owned()),
        observed: Some(observed),
    }
}

/// Detect stored routes that normalize to the same `METHOD path`.
///
/// Returns one finding per colliding canonical task plus the indices that must
/// be skipped: the emitter can only write one operation per method/path, and
/// silently picking a winner would hide the other task forever.
pub(super) fn duplicate_path_template_collisions(
    candidates: &[(RouteFragment, String, String)],
) -> (Vec<HygieneFinding>, BTreeSet<usize>) {
    let mut grouped: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for (index, (route, _, _)) in candidates.iter().enumerate() {
        grouped
            .entry((route.method.as_str().to_owned(), route.path.clone()))
            .or_default()
            .push(index);
    }
    let mut findings = Vec::new();
    let mut duplicate: BTreeSet<usize> = BTreeSet::new();
    for indices in grouped.values().filter(|indices| indices.len() > 1) {
        let colliding: Vec<String> = indices
            .iter()
            .map(|index| candidates[*index].2.clone())
            .collect();
        for index in indices {
            let (route, task_id, target_key) = &candidates[*index];
            findings.push(duplicate_path_template_finding(
                route, task_id, target_key, &colliding,
            ));
            duplicate.insert(*index);
        }
    }
    (findings, duplicate)
}

/// Collect the effective kept-pointer-pruned schemas, routes, and pointer
/// evidence from a re-verification report.
///
/// Shared by assembly emission and probe-plan generation so both derive from
/// the same re-verified, pruned fragment data.
pub(super) fn collect_effective_fragments(
    report: &ReverifyReport,
) -> Result<EffectiveFragments, AppError> {
    let mut schemas: Vec<SchemaFragment> = Vec::new();
    let mut route_candidates: Vec<(RouteFragment, String, String)> = Vec::new();
    let mut evidence: Vec<PointerEvidence> = Vec::new();
    let mut path_findings: Vec<HygieneFinding> = Vec::new();
    for outcome in &report.rows {
        let row = &outcome.row;
        let fragment = &outcome.fragment;
        let mut stored = outcome.evidence.clone();
        let mut findings: Vec<HygieneFinding> = Vec::new();
        // Constraints recorded in the raw stored spelling (`{id:\d+}`,
        // `:id(\d+)`) are kept for the normalized template's findings: the
        // emitted path drops the regex, but the requeue detail should still
        // name it.
        let source_constraints = match fragment {
            DraftFragment::Route(route) => normalize_path_template(&route.path).constraints,
            DraftFragment::Schema(_) => BTreeMap::new(),
        };
        let normalized_fragment = match fragment {
            DraftFragment::Route(route) => {
                let (normalized, route_findings) = normalize_stored_route(route, &mut stored.kept);
                findings.extend(route_findings);
                normalized.map(|route| DraftFragment::Route(Box::new(route)))
            }
            DraftFragment::Schema(_) => Some(fragment.clone()),
        };
        let Some(normalized_fragment) = normalized_fragment else {
            path_findings.extend(findings);
            continue;
        };
        let kept_set: BTreeSet<String> = stored
            .kept
            .iter()
            .map(|kept| kept.pointer.clone())
            .collect();
        let parameter_remap = match &normalized_fragment {
            DraftFragment::Route(route) => RouteParameterRemap::from_kept(route, &kept_set),
            DraftFragment::Schema(_) => RouteParameterRemap::default(),
        };
        if let DraftFragment::Route(route) = &normalized_fragment {
            let base = route_fragment_pointer(route);
            parameter_remap.remap_kept_records(&base, &mut stored.kept);
        }
        let kept_pointers: BTreeSet<String> = stored
            .kept
            .iter()
            .map(|kept| kept.pointer.clone())
            .collect();
        for kept in &stored.kept {
            let evidence_grade =
                parse_evidence(&kept.evidence).ok_or_else(|| AppError::InvalidStoredFragment {
                    task_id: row.task_id.clone(),
                    reason: format!("unknown evidence spelling {:?}", kept.evidence),
                })?;
            evidence.push(PointerEvidence {
                pointer: kept.pointer.clone(),
                evidence: evidence_grade,
                citation: kept.citation.clone(),
                depends_on: kept.depends_on.clone(),
            });
        }
        if let Some(pruned) =
            prune_fragment_to_kept(&normalized_fragment, &kept_pointers, &parameter_remap)
        {
            match pruned {
                DraftFragment::Schema(schema) => schemas.push(schema),
                DraftFragment::Route(route) => {
                    if is_static_fallback_route(&route) {
                        route_candidates.push((
                            *route,
                            row.task_id.clone(),
                            row.target_key.clone(),
                        ));
                        continue;
                    }
                    let mut template = normalize_path_template(&route.path);
                    template.constraints = source_constraints.clone();
                    let issues = check_path_parameters(&route, &template);
                    if issues.is_empty() {
                        route_candidates.push((
                            *route,
                            row.task_id.clone(),
                            row.target_key.clone(),
                        ));
                    } else {
                        findings.extend(path_parameter_findings(
                            &route,
                            &issues,
                            &row.task_id,
                            &row.target_key,
                        ));
                    }
                }
            }
        }
        path_findings.extend(findings);
    }
    // Two stored routes can normalize to the same OpenAPI operation (for
    // example `/users/:id` and `/users/:id(\d+)` both -> `/users/{id}`). The
    // emitter cannot write both, so report each colliding canonical task and
    // skip all of them instead of aborting the whole assembly.
    let (duplicate_findings, duplicate) = duplicate_path_template_collisions(&route_candidates);
    path_findings.extend(duplicate_findings);
    let routes: Vec<RouteFragment> = route_candidates
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !duplicate.contains(index))
        .map(|(_, (route, _, _))| route)
        .collect();
    Ok(EffectiveFragments {
        schemas,
        routes,
        evidence,
        path_findings,
    })
}
