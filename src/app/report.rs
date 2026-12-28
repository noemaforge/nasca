use super::assemble::{AssembleOptions, FragmentEvidence, StaleCitation, VerifiedContract};
use super::assemble_io::resolve_assemble_metadata;
use super::assemble_plan::collect_effective_fragments;
use super::check::{normalize_hygiene_findings, stored_path_findings, stored_type_mismatches};
use super::error::AppError;
use super::payload_types::{NASCA_VERSION, RequeuePayload};
use super::probe_evidence::parse_evidence;
use super::refresh::{REASON_REMOVED_SINCE, task_excluded_reason};
use super::reverify::reverify_stored_rows;
use super::task_builders::TaskPayload;
use super::types::{
    DependencyStats, DropRate, EvidenceMix, HygieneStats, ProbeRunReport, ProbeStats, Rate, Report,
    RouteCoverage, SchemaCoverage,
};
use super::workspace::{App, git_head};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use serde::Deserialize;

use crate::adapters::{
    AdapterRegistry, CombinedAnchorRules, REASON_TEST_CODE, REASON_UNREACHABLE_SCHEMA, route_key,
};
use crate::completeness::CompletenessStatus;
use crate::completeness::{derive_completeness, task_route_key};
use crate::core::dependency::DependencyStatus;
use crate::core::discovery::{Candidate, DiscoverySource, Method, RouteKey, Transport};
use crate::core::evidence::Evidence;
use crate::core::fragment::Citation;
use crate::explain::{ExplainInputs, ExplainQuery, Explanation};
use crate::explorer::ExplorerData;
use crate::io::openapi_emit::{EmitInput, EvidenceProvenance, SecurityScheme, emit};
use crate::io::store::{Task, TaskKind, TaskStatus, VerifiedFragment, format_timestamp, unix_now};
use crate::sarif::SarifFinding;
use crate::semantic_checks::SemanticFindingReport;
use crate::semantic_checks::collect_nullable_pointers;
use crate::type_mismatch::TypeMismatchReport;

/// Stored fragment evidence indexed for SARIF location and resolution lookup.
#[derive(Debug, Default)]
struct SarifFragmentIndex {
    /// Verified citation per task id and kept pointer.
    pub(super) citations: BTreeMap<String, BTreeMap<String, Citation>>,
    /// Kept pointers per task id: a drop at one of these has been resolved.
    pub(super) kept_pointers: BTreeMap<String, BTreeSet<String>>,
}

/// Map every kept evidence pointer to its verified citation, per task id.
fn sarif_fragment_index(fragments: &[VerifiedFragment]) -> SarifFragmentIndex {
    let mut index = SarifFragmentIndex::default();
    for row in fragments {
        let Ok(evidence) = serde_json::from_str::<FragmentEvidence>(&row.evidence_json) else {
            continue;
        };
        let pointers = index.kept_pointers.entry(row.task_id.clone()).or_default();
        let entries = index.citations.entry(row.task_id.clone()).or_default();
        for kept in evidence.kept {
            pointers.insert(kept.pointer.clone());
            if let Some(citation) = kept.citation {
                entries.insert(kept.pointer, citation);
            }
        }
    }
    index
}

/// Citation of `pointer` (or its nearest kept ancestor) for `task_id`.
fn pointer_citation(
    index: &BTreeMap<String, BTreeMap<String, Citation>>,
    task_id: &str,
    pointer: &str,
) -> Option<Citation> {
    let entries = index.get(task_id)?;
    if let Some(citation) = entries.get(pointer) {
        return Some(citation.clone());
    }
    let mut candidate = pointer;
    while let Some((parent, _)) = candidate.rsplit_once('/') {
        if parent.is_empty() {
            break;
        }
        if let Some(citation) = entries.get(parent) {
            return Some(citation.clone());
        }
        candidate = parent;
    }
    None
}

/// Primary source citation recorded on a task's payload (route declaration,
/// handler, or schema declaration), when present.
fn task_primary_citation(task: &Task) -> Option<Citation> {
    let payload = task
        .payload_json
        .as_deref()
        .and_then(|raw| TaskPayload::from_json(raw).ok())?;
    let spans = payload.source_spans();
    spans
        .route_span
        .clone()
        .or_else(|| spans.handler_span.clone())
        .or_else(|| spans.declaration_span.clone())
}

pub(super) fn stored_route_candidate(task: &Task) -> Option<Candidate> {
    let parsed = task
        .payload_json
        .as_deref()
        .and_then(|raw| TaskPayload::from_json(raw).ok())
        .and_then(|payload| match payload {
            TaskPayload::Route(route) => Some((
                route.method,
                route.path,
                route.transport,
                route.discovery_source,
            )),
            _ => None,
        });
    let (method, path, transport, source) = match parsed {
        Some(values) => values,
        None => {
            let (method_text, path) = task.target_key.split_once(' ')?;
            let method = Method::parse(method_text).ok()?;
            let transport = task
                .transport
                .as_deref()
                .and_then(|value| Transport::parse(value).ok())
                .unwrap_or(Transport::Http);
            let source = DiscoverySource::parse(task.discovery_source.as_deref()?).ok()?;
            (method, path.to_owned(), transport, source)
        }
    };
    Some(Candidate {
        key: route_key(method, &path),
        source,
        transport,
    })
}

fn task_requeue_payload(task: &Task) -> Option<RequeuePayload> {
    let raw = task.payload_json.as_deref()?;
    match TaskPayload::from_json(raw).ok()? {
        TaskPayload::Requeue(payload) => Some(payload),
        _ => None,
    }
}

pub(crate) fn task_requeue_reason(task: &Task) -> Option<String> {
    task_requeue_payload(task).map(|payload| payload.reason)
}

pub(super) fn task_schema_excluded_reason(task: &Task) -> Option<String> {
    let raw = task.payload_json.as_deref()?;
    match TaskPayload::from_json(raw).ok()? {
        TaskPayload::Schema(payload) => payload.excluded_reason,
        _ => None,
    }
}

/// Anchor tables for the built-in adapters that detect `repo_root`.
///
/// A repository no built-in adapter detects yields
/// [`CombinedAnchorRules::default`] (the empty fail-closed policy): framework
/// status-symbol and implicit-200 anchors cannot match, while
/// framework-independent anchors (operation declarations, identifiers,
/// security guards, explicit numeric status codes) still work.
pub(super) fn detected_anchor_rules(repo_root: &Path) -> CombinedAnchorRules {
    AdapterRegistry::with_builtin_adapters().detected_anchor_rules(repo_root)
}

pub(super) fn sidecar_element_count(evidence_json: &str) -> Result<usize, AppError> {
    #[derive(Deserialize)]
    struct Sidecar {
        elements: BTreeMap<String, serde_json::Value>,
    }
    let sidecar: Sidecar = serde_json::from_str(evidence_json)?;
    Ok(sidecar.elements.len())
}

impl App {
    /// Re-verify the workspace and return the effective contract data used by
    /// port brief generation (issue #140).
    ///
    /// This is the read-only counterpart of assembly and probe-plan generation:
    /// stored fragments are pruned to their currently verified kept pointers,
    /// then emitted in memory. No OpenAPI files are written and no store rows,
    /// drops, or requeues are mutated. Stale citations and unexpressible route
    /// paths fail closed instead of producing an incomplete brief.
    pub fn verified_contract_for_brief(&self) -> Result<VerifiedContract, AppError> {
        Ok(self
            .verified_contract("generate port briefs", None, false)?
            .0)
    }

    /// Re-verify the workspace and return the `openapi.yaml` and
    /// `evidence.json` contents that assembly would write, without writing
    /// them or changing the store (issue #136). Stale citations fail closed.
    pub fn verified_outputs(&self) -> Result<(String, String), AppError> {
        let (yaml, evidence_json, _) = self.outputs(false)?;
        Ok((yaml, evidence_json))
    }

    /// [`Self::verified_outputs`] for a reader who is told about stale
    /// citations (issue #147): the outputs leave the stale elements out, as
    /// assembly does, and the stale citations are returned.
    pub fn verified_outputs_and_stale(
        &self,
    ) -> Result<(String, String, Vec<StaleCitation>), AppError> {
        self.outputs(true)
    }

    fn outputs(&self, allow_stale: bool) -> Result<(String, String, Vec<StaleCitation>), AppError> {
        let commit = self.repo_root.as_deref().map(git_head).unwrap_or_default();
        let provenance = EvidenceProvenance {
            commit,
            nasca_version: NASCA_VERSION.to_owned(),
            generated_at: format_timestamp(unix_now()),
        };
        let (contract, evidence_json, stale) =
            self.verified_contract("export", Some(provenance), allow_stale)?;
        Ok((contract.yaml, evidence_json, stale))
    }

    /// Shared read-only assembly: the contract, its sidecar JSON, and the stale
    /// citations whose elements both leave out.
    fn verified_contract(
        &self,
        purpose: &str,
        provenance: Option<EvidenceProvenance>,
        allow_stale: bool,
    ) -> Result<(VerifiedContract, String, Vec<StaleCitation>), AppError> {
        let repo_root = self
            .repo_root
            .clone()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?;
        let store = self.require_store()?;
        let report = reverify_stored_rows(store, &repo_root)?;
        if !allow_stale && !report.verify.stale.is_empty() {
            return Err(AppError::StaleCitations {
                count: report.verify.stale.len(),
                stale: report.verify.stale.clone(),
            });
        }
        let effective = collect_effective_fragments(&report)?;
        if let Some(finding) = effective.path_findings.first() {
            return Err(AppError::InvalidStoredFragment {
                task_id: finding.task_id.clone(),
                reason: format!(
                    "cannot {purpose} while a route is unexpressible: {}",
                    finding.detail
                ),
            });
        }
        let metadata = resolve_assemble_metadata(
            &repo_root,
            &AssembleOptions::default(),
            store.get_meta()?.as_ref(),
        )?;
        let nullable_pointers = collect_nullable_pointers(&effective.schemas, &effective.routes);
        let security_schemes: Vec<SecurityScheme> = effective
            .routes
            .iter()
            .filter_map(|route| route.security.as_ref())
            .map(SecurityScheme::from_draft)
            .collect();
        let input = EmitInput::new(&effective.schemas, &effective.routes, &effective.evidence)
            .with_security_schemes(&security_schemes)
            .with_title(metadata.title)
            .with_version(metadata.api_version)
            .with_servers(metadata.servers)
            .with_nullable_pointers(nullable_pointers);
        let input = match provenance {
            Some(provenance) => input.with_provenance(provenance),
            None => input,
        };
        let output = emit(&input)?;
        let contract = VerifiedContract {
            yaml: output.yaml,
            commit: git_head(&repo_root),
            schemas: effective.schemas,
            routes: effective.routes,
            evidence: effective.evidence,
        };
        Ok((contract, output.evidence_json, report.verify.stale))
    }

    /// Explain stored provenance for one target (issue #109).
    ///
    /// Reads `state.db` only and answers why an element has its evidence
    /// grade, why it was dropped, or why a task is in its state. The target
    /// may be a canonical JSON Pointer, a route key, a schema name/property,
    /// a task id, or an element-kind-filtered query; see [`ExplainQuery`] and
    /// [`crate::explain`] for resolution rules. Citation snippets are quoted
    /// from stored citations and findings come from stored requeue payloads;
    /// source files are never read. Malformed stored fragments are reported in
    /// `notes` instead of failing the explanation. An unmatched target is not
    /// an error: the result has `resolved = false` plus nearest-name
    /// suggestions.
    pub fn explain(&self, query: &ExplainQuery) -> Result<Explanation, AppError> {
        let store = self.require_store()?;
        let tasks = store.list_tasks(None, None)?;
        let drops = store.list_drops()?;
        let fragments = store.list_verified_fragments()?;
        let probe_runs = store.list_probe_runs()?;
        let meta = store.get_meta()?;
        let completeness = derive_completeness(&tasks, &fragments, &probe_runs, meta.as_ref());
        Ok(crate::explain::explain(
            query,
            &ExplainInputs {
                tasks: &tasks,
                drops: &drops,
                fragments: &fragments,
                probe_runs: &probe_runs,
                completeness: &completeness,
                meta: meta.as_ref(),
            },
        ))
    }

    /// Compute the workspace scorecard from `state.db`.
    ///
    /// Works on an empty workspace (all counts zero). Breakdowns use
    /// `BTreeMap` keys so JSON and human output are deterministic; rates are
    /// serialized as exact integer counts plus rounded basis points (no
    /// floating-point NaN/infinity). See [`Report`] for each section.
    pub fn report(&self) -> Result<Report, AppError> {
        let store = self.require_store()?;
        let tasks = store.list_tasks(None, None)?;
        let drops = store.list_drops()?;
        let fragments = store.list_verified_fragments()?;
        let probe_runs = store.list_probe_runs()?;
        let kept_total = store.count_kept_elements()?;

        let mut schema_coverage = SchemaCoverage::default();
        let mut coverage = RouteCoverage {
            total: 0,
            done: 0,
            pending: 0,
            claimed: 0,
            excluded: 0,
            unaccounted: 0,
            excluded_reasons: BTreeMap::new(),
        };
        // Canonical identities already accounted by a route task row; an
        // exclusion row for one of these keys is a collapsed duplicate, not a
        // distinct operation (issue #161).
        let route_task_keys: HashSet<RouteKey> = tasks
            .iter()
            .filter(|task| task.kind == TaskKind::Route)
            .filter_map(task_route_key)
            .collect();
        let mut exclusion_keys: HashSet<RouteKey> = HashSet::new();
        let mut hygiene = HygieneStats {
            requeue_tasks: 0,
            pending: 0,
            claimed: 0,
            done: 0,
            excluded: 0,
            by_reason: BTreeMap::new(),
            hygiene_findings: 0,
            by_hygiene_finding: BTreeMap::new(),
        };
        for task in &tasks {
            let is_route_exclusion = task.kind == TaskKind::Requeue
                && task.status == TaskStatus::Excluded
                && task.id.starts_with("exclude:");
            if is_route_exclusion {
                // Adapter route exclusions are route coverage, not hygiene work.
                let reason = task_requeue_reason(task).unwrap_or_else(|| "unknown".to_owned());
                if reason == REASON_TEST_CODE {
                    // Skipped test sources are not API operations. They are
                    // not stored as task rows today; if one ever is, it must
                    // not inflate the route surface.
                    continue;
                }
                // One count per canonical route: the first exclusion row for a
                // key that no route task covers adds to `excluded`; later rows
                // for the same key are collapsed duplicates and are surfaced
                // as `unaccounted` instead of silently inflating `total`.
                match task_route_key(task) {
                    Some(key) if route_task_keys.contains(&key) => {
                        coverage.unaccounted += 1;
                    }
                    Some(key) if !exclusion_keys.insert(key) => {
                        coverage.unaccounted += 1;
                    }
                    _ => {
                        coverage.excluded += 1;
                        *coverage.excluded_reasons.entry(reason).or_default() += 1;
                    }
                }
                continue;
            }
            match task.kind {
                TaskKind::Schema => {
                    schema_coverage.total += 1;
                    match task.status {
                        TaskStatus::Done => schema_coverage.done += 1,
                        TaskStatus::Pending => schema_coverage.pending += 1,
                        TaskStatus::Claimed => schema_coverage.claimed += 1,
                        TaskStatus::Excluded => {
                            schema_coverage.excluded += 1;
                            let reason = task_schema_excluded_reason(task)
                                .unwrap_or_else(|| "unknown".to_owned());
                            if reason == REASON_UNREACHABLE_SCHEMA {
                                schema_coverage.parked += 1;
                            }
                            *schema_coverage
                                .excluded_reasons
                                .entry(reason)
                                .or_insert(0usize) += 1;
                        }
                    }
                }
                TaskKind::Route => match task.status {
                    TaskStatus::Done => coverage.done += 1,
                    TaskStatus::Pending => coverage.pending += 1,
                    TaskStatus::Claimed => coverage.claimed += 1,
                    TaskStatus::Excluded => {
                        coverage.excluded += 1;
                        let reason = task_excluded_reason(task)
                            .or_else(|| task_requeue_reason(task))
                            .unwrap_or_else(|| "unknown".to_owned());
                        *coverage.excluded_reasons.entry(reason).or_default() += 1;
                    }
                },
                TaskKind::Requeue => {
                    hygiene.requeue_tasks += 1;
                    match task.status {
                        TaskStatus::Done => hygiene.done += 1,
                        TaskStatus::Pending => hygiene.pending += 1,
                        TaskStatus::Claimed => hygiene.claimed += 1,
                        TaskStatus::Excluded => hygiene.excluded += 1,
                    }
                    if let Some(payload) = task_requeue_payload(task) {
                        *hygiene.by_reason.entry(payload.reason).or_default() += 1;
                        if let Some(finding) = payload.hygiene_finding {
                            hygiene.hygiene_findings += 1;
                            *hygiene.by_hygiene_finding.entry(finding).or_default() += 1;
                        }
                    }
                }
            }
        }
        coverage.total = coverage.done + coverage.pending + coverage.claimed + coverage.excluded;
        schema_coverage.reachable = schema_coverage.total.saturating_sub(schema_coverage.parked);

        let mut by_element_kind = BTreeMap::new();
        let mut by_drop_reason = BTreeMap::new();
        // `refresh` appends retirement audit rows for removed routes/schemas
        // with reason `removed_since`. They are not citation-gate drops, so
        // they stay out of the drop rate (the retirement reason is reported
        // through task coverage and `RefreshSummary` instead).
        let mut dropped = 0usize;
        for drop in &drops {
            if drop.drop_reason == REASON_REMOVED_SINCE {
                continue;
            }
            dropped += 1;
            *by_element_kind
                .entry(drop.element_kind.clone())
                .or_default() += 1;
            *by_drop_reason.entry(drop.drop_reason.clone()).or_default() += 1;
        }
        let proposed = kept_total + dropped;
        let drop_rate = DropRate {
            dropped,
            kept: kept_total,
            proposed,
            rate: Rate::from_counts(dropped, proposed),
            by_element_kind,
            by_drop_reason,
        };

        let mut evidence_mix = EvidenceMix {
            total: 0,
            static_count: 0,
            cited: 0,
            inferred: 0,
            observed: 0,
        };
        let mut dependencies = DependencyStats::default();
        for row in &fragments {
            let evidence: FragmentEvidence =
                serde_json::from_str(&row.evidence_json).map_err(|err| {
                    AppError::InvalidStoredFragment {
                        task_id: row.task_id.clone(),
                        reason: format!("evidence_json: {err}"),
                    }
                })?;
            for kept in &evidence.kept {
                let grade = parse_evidence(&kept.evidence).ok_or_else(|| {
                    AppError::InvalidStoredFragment {
                        task_id: row.task_id.clone(),
                        reason: format!("unknown evidence spelling {:?}", kept.evidence),
                    }
                })?;
                evidence_mix.total += 1;
                match grade {
                    Evidence::Static => evidence_mix.static_count += 1,
                    Evidence::Cited => evidence_mix.cited += 1,
                    Evidence::Inferred => evidence_mix.inferred += 1,
                    Evidence::Observed(_) => evidence_mix.observed += 1,
                }
                dependencies.elements += 1;
                dependencies.total += kept.depends_on.len();
                for dependency in &kept.depends_on {
                    *dependencies
                        .by_kind
                        .entry(dependency.kind.as_str().to_owned())
                        .or_default() += 1;
                }
                // Three disjoint buckets (with / without / unknown) plus
                // `partial`, which refines the non-empty bucket instead of
                // overlapping it (review L7).
                let status = kept.dependency_state();
                if kept.depends_on.is_empty() {
                    match status {
                        DependencyStatus::Known => dependencies.without_dependencies += 1,
                        DependencyStatus::Unknown => dependencies.unknown += 1,
                    }
                } else {
                    dependencies.with_dependencies += 1;
                    if status == DependencyStatus::Unknown {
                        dependencies.partial += 1;
                    }
                }
            }
        }

        let mut probe_entries = Vec::with_capacity(probe_runs.len());
        let mut finished = 0usize;
        for run in &probe_runs {
            if run.finished_at.is_some() {
                finished += 1;
            }
            let summary = run.summary_json.as_deref().map(|raw| {
                let mut summary = serde_json::from_str::<serde_json::Value>(raw)
                    .unwrap_or_else(|_| serde_json::Value::String(raw.to_owned()));
                if let Some(summary) = summary.as_object_mut() {
                    summary.remove("observations");
                }
                summary
            });
            probe_entries.push(ProbeRunReport {
                id: run.id,
                base_url: run.base_url.clone(),
                started_at: run.started_at.clone(),
                finished_at: run.finished_at.clone(),
                summary,
            });
        }
        let runs = probe_entries.len();
        let probes = ProbeStats {
            runs,
            finished,
            unfinished: runs - finished,
            entries: probe_entries,
        };

        let type_mismatches = TypeMismatchReport::from_mismatches(stored_type_mismatches(store)?);
        let semantic_findings =
            SemanticFindingReport::from_findings(self.stored_semantic_findings()?);
        let meta = store.get_meta()?;
        let completeness = derive_completeness(&tasks, &fragments, &probe_runs, meta.as_ref());

        Ok(Report {
            schema_coverage,
            route_coverage: coverage,
            drop_rate,
            evidence_mix,
            dependencies,
            hygiene,
            type_mismatches,
            semantic_findings,
            completeness,
            probes,
        })
    }

    /// Build the self-contained HTML evidence explorer data (issue #116).
    ///
    /// Reads `state.db` only: the stored tasks, verified fragments and their
    /// kept-element evidence, the append-only drops log, probe runs, and
    /// workspace metadata. The result is deterministic for identical stored
    /// state: no timestamp or absolute path is added.
    pub fn evidence_explorer(&self, report: &Report) -> Result<ExplorerData, AppError> {
        let store = self.require_store()?;
        let tasks = store.list_tasks(None, None)?;
        let drops = store.list_drops()?;
        let fragments = store.list_verified_fragments()?;
        let probe_runs = store.list_probe_runs()?;
        let meta = store.get_meta()?;
        Ok(crate::explorer::build(
            report,
            &tasks,
            &drops,
            &fragments,
            &probe_runs,
            meta.as_ref(),
        ))
    }

    /// Build the SARIF findings for the workspace report (issue #111).
    ///
    /// Read-only over `state.db`: unresolved citation-gate drops with their
    /// recorded citation (retirement audit rows, drops on done tasks, and
    /// pointers that are kept again are skipped), stored type mismatches and
    /// semantic findings (located at the nearest kept evidence pointer,
    /// falling back to the owning task's declaration span), path-template
    /// findings, route exclusions (unresolved framework mounts included), open
    /// hygiene requeues, and completeness rows classified `unknown`/`absent`.
    /// Findings with no real citation carry no location; their message names
    /// the pointer or target.
    ///
    /// Stale citations from re-verification and policy violations are added by
    /// the CLI, which owns those reports ([`App::verify`] and
    /// [`crate::policy`]).
    pub fn sarif_findings(&self) -> Result<Vec<SarifFinding>, AppError> {
        let store = self.require_store()?;
        let tasks = store.list_tasks(None, None)?;
        let drops = store.list_drops()?;
        let fragments = store.list_verified_fragments()?;
        let probe_runs = store.list_probe_runs()?;
        let meta = store.get_meta()?;
        let index = sarif_fragment_index(&fragments);
        let citations = &index.citations;
        let tasks_by_id: BTreeMap<&str, &Task> =
            tasks.iter().map(|task| (task.id.as_str(), task)).collect();

        let mut findings = Vec::new();
        for drop in &drops {
            // Audit rows and findings the workspace has since resolved are not
            // active findings: `removed_since` is retirement audit (the report
            // excludes it from the drop rate), a done task has been answered,
            // and a pointer that is kept again has been corrected.
            if drop.drop_reason == REASON_REMOVED_SINCE {
                continue;
            }
            if tasks_by_id
                .get(drop.task_id.as_str())
                .is_some_and(|task| task.status == TaskStatus::Done)
            {
                continue;
            }
            if index
                .kept_pointers
                .get(&drop.task_id)
                .is_some_and(|pointers| pointers.contains(&drop.pointer))
            {
                continue;
            }
            let citation: Option<Citation> =
                serde_json::from_str(&drop.citation_json).unwrap_or(None);
            findings.push(SarifFinding::from_drop(
                &drop.task_id,
                &drop.element_kind,
                &drop.pointer,
                &drop.drop_reason,
                citation.as_ref(),
            ));
        }
        for mismatch in stored_type_mismatches(store)? {
            let task_id = format!("schema:{}", mismatch.schema);
            let citation = pointer_citation(citations, &task_id, &mismatch.pointer).or_else(|| {
                tasks_by_id
                    .get(task_id.as_str())
                    .and_then(|task| task_primary_citation(task))
            });
            findings.push(SarifFinding::from_type_mismatch(
                &mismatch,
                citation.as_ref(),
            ));
        }
        for finding in self.stored_semantic_findings()? {
            let citation =
                pointer_citation(citations, &finding.task_id, &finding.pointer).or_else(|| {
                    tasks_by_id
                        .get(finding.task_id.as_str())
                        .and_then(|task| task_primary_citation(task))
                });
            findings.push(SarifFinding::from_semantic(&finding, citation.as_ref()));
        }
        let mut path_findings = stored_path_findings(&fragments)?;
        normalize_hygiene_findings(&mut path_findings);
        for finding in &path_findings {
            let citation =
                pointer_citation(citations, &finding.task_id, &finding.pointer).or_else(|| {
                    tasks_by_id
                        .get(finding.task_id.as_str())
                        .and_then(|task| task_primary_citation(task))
                });
            findings.push(SarifFinding::from_path_finding(finding, citation.as_ref()));
        }
        for task in &tasks {
            if task.kind != TaskKind::Requeue {
                continue;
            }
            if task.id.starts_with("exclude:") {
                let reason = task_requeue_reason(task).unwrap_or_else(|| "unknown".to_owned());
                findings.push(SarifFinding::from_exclusion(
                    &task.id,
                    &task.target_key,
                    &reason,
                ));
                continue;
            }
            // Only open requeues are active findings; done/excluded rows are
            // history that the workspace has already resolved.
            if !matches!(task.status, TaskStatus::Pending | TaskStatus::Claimed) {
                continue;
            }
            let Some(payload) = task_requeue_payload(task) else {
                continue;
            };
            let Some(code) = payload.hygiene_finding.as_deref() else {
                continue;
            };
            let citation = payload
                .source_spans
                .route_span
                .clone()
                .or_else(|| payload.source_spans.handler_span.clone())
                .or_else(|| payload.source_spans.declaration_span.clone())
                .or_else(|| {
                    // The pointer belongs to the canonical target, not the
                    // `requeue:` row that carries the payload.
                    let pointer = payload.pointer.as_deref()?;
                    let task_id = payload.canonical_task_id.as_deref().unwrap_or(&task.id);
                    pointer_citation(citations, task_id, pointer)
                })
                .or_else(|| {
                    payload
                        .canonical_task_id
                        .as_deref()
                        .and_then(|id| tasks_by_id.get(id))
                        .and_then(|task| task_primary_citation(task))
                });
            findings.push(SarifFinding::from_requeue_hygiene(
                code,
                &task.id,
                &task.target_key,
                payload.pointer.as_deref(),
                citation.as_ref(),
            ));
        }
        let completeness = derive_completeness(&tasks, &fragments, &probe_runs, meta.as_ref());
        for row in &completeness.rows {
            if !matches!(
                row.status,
                CompletenessStatus::Unknown | CompletenessStatus::Absent
            ) {
                continue;
            }
            let citation = row
                .workspace_pointer()
                .and_then(|pointer| pointer_citation(citations, &row.subject, pointer))
                .or_else(|| {
                    tasks_by_id
                        .get(row.subject.as_str())
                        .and_then(|task| task_primary_citation(task))
                });
            if let Some(finding) = SarifFinding::from_completeness_row(row, citation.as_ref()) {
                findings.push(finding);
            }
        }
        Ok(findings)
    }
}
