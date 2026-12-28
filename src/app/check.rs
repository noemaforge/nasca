use super::assemble::{FragmentEvidence, OPENAPI_FILENAME, VerifyResult};
use super::assemble_plan::{
    RouteParameterRemap, duplicate_path_template_collisions, normalize_stored_route,
    path_parameter_findings,
};
use super::error::AppError;
use super::payload_types::RequeuePayload;
use super::prune::prune_fragment_to_kept;
use super::report::detected_anchor_rules;
use super::reverify::reverify_stored_rows;
use super::task_builders::TaskPayload;
use super::types::{CheckResult, CheckStatus};
use super::workspace::App;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::adapters::{AdapterProperty, CombinedAnchorRules};
use crate::completeness::derive_completeness;
use crate::core::evidence::ElementKind;
use crate::core::fragment::{DraftFragment, RouteFragment, SourceKind};
use crate::core::path_template::normalize_path_template;
use crate::io::pointer::{is_static_fallback_route, route_fragment_pointer, route_pointer};
use crate::io::store::{Store, StoreError, StoreTx, Task, TaskKind, VerifiedFragment};
use crate::io::vimanam::{HygieneFinding, VimanamOptions};
use crate::io::vimanam::{VimanamRunner, VimanamStatus, derive_hygiene_findings};
use crate::path_parameters::check_path_parameters;
use crate::semantic_checks::{DeriveShape, SemanticFinding};
use crate::semantic_checks::{
    FragmentCheckInput, check_fragment, derive_shape, handler_body, handler_status_evidence,
    language_for_file, normalize_semantic_findings,
};
use crate::type_mismatch::{FINDING_TYPE_MISMATCH, TypeMismatch, derive_type_mismatches};

/// Open a short-lived writable connection to the same workspace database and
/// enqueue hygiene requeue tasks inside one transaction.
fn enqueue_hygiene_requeues(
    store_path: &Path,
    findings: &[HygieneFinding],
) -> Result<usize, StoreError> {
    if findings.is_empty() {
        return Ok(0);
    }
    let mut store = Store::open(store_path)?;
    store.with_transaction(|tx| enqueue_hygiene_requeues_tx(tx, findings))
}

/// Enqueue one `requeue:<target_key>` task per distinct canonical task
/// affected by `findings` inside a transaction.
///
/// Findings for a task are sorted deterministically by `(kind, pointer,
/// element_kind, detail)`; the first is the representative. Its `kind` is
/// used as both `reason` and `hygiene_finding`. Existing terminal
/// (`done`/`excluded`) rows are reopened to `pending` with their lease
/// cleared, while pending/claimed rows preserve status and lease through
/// [`StoreTx::enqueue_requeue_task`].
pub(super) fn enqueue_hygiene_requeues_tx(
    tx: &mut StoreTx<'_>,
    findings: &[HygieneFinding],
) -> Result<usize, StoreError> {
    let mut grouped: BTreeMap<&str, Vec<&HygieneFinding>> = BTreeMap::new();
    for finding in findings {
        grouped
            .entry(finding.task_id.as_str())
            .or_default()
            .push(finding);
    }
    let mut enqueued = 0usize;
    for (task_id, mut group) in grouped {
        group.sort_by(|left, right| {
            left.kind
                .cmp(&right.kind)
                .then_with(|| left.pointer.cmp(&right.pointer))
                .then_with(|| left.element_kind.cmp(&right.element_kind))
                .then_with(|| left.detail.cmp(&right.detail))
        });
        let representative = group[0];
        let target_key = representative.target_key.clone();
        let requeue_task_id = format!("requeue:{target_key}");
        let canonical_kind = task_id
            .split_once(':')
            .and_then(|(prefix, _)| match prefix {
                "route" => Some(TaskKind::Route.as_str()),
                "schema" => Some(TaskKind::Schema.as_str()),
                _ => None,
            })
            .map(str::to_owned);
        let mut payload = RequeuePayload::new(
            requeue_task_id.clone(),
            target_key.clone(),
            representative.kind.clone(),
        );
        payload.http_status = None;
        payload.response_json = None;
        payload.pointer = Some(representative.pointer.clone());
        payload.element_kind = Some(representative.element_kind.clone());
        payload.expected = representative.expected.clone();
        payload.observed = representative.observed.clone();
        payload.canonical_task_id = Some(task_id.to_owned());
        payload.canonical_kind = canonical_kind;
        payload.hygiene_finding = Some(representative.kind.clone());
        let mut discovery_source = None;
        let mut transport = None;
        if let Some(canonical) = tx.get_task(task_id)? {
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
        let mut task = Task::pending(requeue_task_id, TaskKind::Requeue, target_key);
        task.transport = transport;
        task.discovery_source = discovery_source;
        task.payload_json = Some(payload_json);
        tx.enqueue_requeue_task(&task)?;
        enqueued += 1;
    }
    Ok(enqueued)
}

/// Map one derived type mismatch onto a `type-mismatch` hygiene finding.
pub(super) fn type_mismatch_finding(mismatch: &TypeMismatch) -> HygieneFinding {
    let kind = FINDING_TYPE_MISMATCH;
    let task_id = format!("schema:{}", mismatch.schema);
    let pointer = mismatch.pointer.clone();
    let dedup_key = format!("{kind}|{task_id}|{pointer}");
    HygieneFinding {
        kind: kind.to_owned(),
        task_id,
        target_key: mismatch.schema.clone(),
        pointer,
        element_kind: ElementKind::RequestField.as_str().to_owned(),
        detail: mismatch.detail(),
        dedup_key,
        expected: Some(mismatch.expected()),
        observed: Some(mismatch.observed()),
    }
}

/// Sort hygiene findings by the canonical deterministic key and deduplicate
/// by `dedup_key`, preserving the first witness.
pub(super) fn normalize_hygiene_findings(findings: &mut Vec<HygieneFinding>) {
    findings.sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.task_id.cmp(&right.task_id))
            .then_with(|| left.pointer.cmp(&right.pointer))
            .then_with(|| left.element_kind.cmp(&right.element_kind))
            .then_with(|| left.detail.cmp(&right.detail))
    });
    let mut seen = BTreeSet::new();
    findings.retain(|finding| seen.insert(finding.dedup_key.clone()));
}

/// `requeue:<target_key>` ids implied by `findings`, sorted and deduplicated.
pub(super) fn requeue_task_ids_for(findings: &[HygieneFinding]) -> Vec<String> {
    let mut ids: Vec<String> = findings
        .iter()
        .map(|finding| format!("requeue:{}", finding.target_key))
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Read-only derivation of schema type mismatches from stored verified schema
/// fragments and the canonical schema task payload property metadata.
pub(super) fn stored_type_mismatches(store: &Store) -> Result<Vec<TypeMismatch>, AppError> {
    let metadata_by_task = schema_property_metadata_by_task(store)?;

    let fragments = store.list_verified_fragments()?;
    let mut mismatches = Vec::new();
    for row in &fragments {
        if row.kind != "schema" {
            continue;
        }
        let Some(metadata) = metadata_by_task.get(&row.task_id) else {
            continue;
        };
        let fragment: DraftFragment = serde_json::from_str(&row.fragment_json).map_err(|err| {
            AppError::InvalidStoredFragment {
                task_id: row.task_id.clone(),
                reason: format!("fragment_json: {err}"),
            }
        })?;
        let DraftFragment::Schema(schema) = fragment else {
            continue;
        };
        mismatches.extend(derive_type_mismatches(
            &schema.name,
            &schema.properties,
            metadata,
        ));
    }
    mismatches.sort_by(|left, right| {
        left.schema
            .cmp(&right.schema)
            .then_with(|| left.property.cmp(&right.property))
    });
    Ok(mismatches)
}

/// Property metadata of every canonical deterministic schema task, keyed by
/// task id then effective wire name.
fn schema_property_metadata_by_task(
    store: &Store,
) -> Result<BTreeMap<String, BTreeMap<String, AdapterProperty>>, AppError> {
    let tasks = store.list_tasks(Some(TaskKind::Schema), None)?;
    let mut metadata_by_task = BTreeMap::new();
    for task in &tasks {
        let Some(raw) = task.payload_json.as_deref() else {
            continue;
        };
        let Ok(TaskPayload::Schema(schema)) = TaskPayload::from_json(raw) else {
            continue;
        };
        if schema.source_kind != SourceKind::DeterministicStatic
            || schema.task_id != task.id
            || schema.schema_name != task.target_key
        {
            continue;
        }
        metadata_by_task.insert(task.id.clone(), schema.source_spans.property_metadata);
    }
    Ok(metadata_by_task)
}

/// Status evidence from the handler cited by a stored route task, when the
/// handler source is readable and its body window is unambiguous.
pub(super) fn route_status_evidence(
    repo_root: &Path,
    task: &Task,
    rules: &CombinedAnchorRules,
    source_cache: &mut BTreeMap<String, Option<String>>,
) -> Option<crate::semantic_checks::StatusEvidence> {
    let payload = task
        .payload_json
        .as_deref()
        .and_then(|raw| TaskPayload::from_json(raw).ok())?;
    let TaskPayload::Route(route) = payload else {
        return None;
    };
    let handler = route.source_spans.handler_span.as_ref()?;
    let source = source_cache
        .entry(handler.file.clone())
        .or_insert_with(|| fs::read_to_string(repo_root.join(&handler.file)).ok())
        .as_deref()?;
    let language = language_for_file(&handler.file);
    let body = handler_body(source, handler, language)?;
    Some(handler_status_evidence(&body, language, rules))
}

/// Derive shapes of schemas referenced by a stored route task, from nearby
/// schema spans and schema-index citations.
pub(super) fn route_schema_derive_shapes(task: &Task) -> BTreeMap<String, DeriveShape> {
    let mut shapes = BTreeMap::new();
    let Some(payload) = task
        .payload_json
        .as_deref()
        .and_then(|raw| TaskPayload::from_json(raw).ok())
    else {
        return shapes;
    };
    let TaskPayload::Route(route) = payload else {
        return shapes;
    };
    let mut snippets: BTreeMap<&str, &str> = BTreeMap::new();
    for (name, span) in &route.source_spans.nearby_schema_spans {
        snippets
            .entry(name.as_str())
            .or_insert(span.snippet.as_str());
    }
    for entry in &route.schema_index {
        if let Some(citation) = &entry.citation {
            snippets
                .entry(entry.name.as_str())
                .or_insert(citation.snippet.as_str());
        }
    }
    for (name, snippet) in snippets {
        if let Some(shape) = derive_shape(snippet) {
            shapes.insert(name.to_owned(), shape);
        }
    }
    shapes
}

/// Map one semantic finding onto its hygiene finding (the finding code is the
/// check's kebab-case kind).
pub(super) fn semantic_finding_to_hygiene(finding: &SemanticFinding) -> HygieneFinding {
    HygieneFinding {
        kind: finding.kind.as_str().to_owned(),
        task_id: finding.task_id.clone(),
        target_key: finding.target_key.clone(),
        pointer: finding.pointer.clone(),
        element_kind: finding.element_kind.clone(),
        detail: finding.detail.clone(),
        dedup_key: finding.dedup_key(),
        expected: finding.expected.clone(),
        observed: finding.observed.clone(),
    }
}

/// Read-only derivation of path-template findings from stored verified route
/// fragments: normalize each stored path, prune to its kept parameter pointers,
/// and report unexpressible forms or path-parameter mismatches. Mirrors the
/// route normalization `collect_effective_fragments` performs for assembly.
pub(super) fn stored_path_findings(
    rows: &[VerifiedFragment],
) -> Result<Vec<HygieneFinding>, AppError> {
    let mut findings: Vec<HygieneFinding> = Vec::new();
    let mut candidates: Vec<(RouteFragment, String, String)> = Vec::new();
    for row in rows {
        if row.kind != "route" {
            continue;
        }
        let fragment: DraftFragment = serde_json::from_str(&row.fragment_json).map_err(|err| {
            AppError::InvalidStoredFragment {
                task_id: row.task_id.clone(),
                reason: format!("fragment_json: {err}"),
            }
        })?;
        let DraftFragment::Route(route) = fragment else {
            continue;
        };
        let mut stored: FragmentEvidence =
            serde_json::from_str(&row.evidence_json).map_err(|err| {
                AppError::InvalidStoredFragment {
                    task_id: row.task_id.clone(),
                    reason: format!("evidence_json: {err}"),
                }
            })?;
        let source_constraints = normalize_path_template(&route.path).constraints;
        let (normalized, mut row_findings) = normalize_stored_route(&route, &mut stored.kept);
        let Some(normalized) = normalized else {
            findings.extend(row_findings);
            continue;
        };
        let kept_set: BTreeSet<String> = stored
            .kept
            .iter()
            .map(|kept| kept.pointer.clone())
            .collect();
        let parameter_remap = RouteParameterRemap::from_kept(&normalized, &kept_set);
        parameter_remap.remap_kept_records(&route_fragment_pointer(&normalized), &mut stored.kept);
        let kept_pointers: BTreeSet<String> = stored
            .kept
            .iter()
            .map(|kept| kept.pointer.clone())
            .collect();
        if let Some(DraftFragment::Route(pruned)) = prune_fragment_to_kept(
            &DraftFragment::Route(Box::new(normalized)),
            &kept_pointers,
            &parameter_remap,
        ) && !is_static_fallback_route(&pruned)
        {
            let mut template = normalize_path_template(&pruned.path);
            template.constraints = source_constraints;
            let issues = check_path_parameters(&pruned, &template);
            if issues.is_empty() {
                candidates.push((*pruned, row.task_id.clone(), row.target_key.clone()));
            } else {
                row_findings.extend(path_parameter_findings(
                    &pruned,
                    &issues,
                    &row.task_id,
                    &row.target_key,
                ));
            }
        }
        findings.extend(row_findings);
    }
    findings.extend(duplicate_path_template_collisions(&candidates).0);
    Ok(findings)
}

/// Map every normalized route target key (`METHOD /users/{id}`) back to the
/// stored raw route identity (`route:GET /users/:id`, `GET /users/:id`).
///
/// The assembled spec uses normalized paths, so a `vimanam surface` finding
/// names the normalized operation. Hygiene requeues must answer the stored
/// canonical task instead, or the agent has no task row or source spans.
pub(super) fn raw_route_identities(
    rows: &[VerifiedFragment],
) -> Result<BTreeMap<String, (String, String)>, AppError> {
    let mut identities: BTreeMap<String, (String, String)> = BTreeMap::new();
    // Deterministic attribution: when several raw routes normalize to the
    // same operation (assembly reports `duplicate-path-template` for all of
    // them), the lexicographically first task id wins. Collision findings
    // still name every route; this map only decides which one answers a
    // surface finding.
    let mut routes: Vec<&VerifiedFragment> =
        rows.iter().filter(|row| row.kind == "route").collect();
    routes.sort_by(|left, right| left.task_id.cmp(&right.task_id));
    for row in routes {
        let fragment: DraftFragment = serde_json::from_str(&row.fragment_json).map_err(|err| {
            AppError::InvalidStoredFragment {
                task_id: row.task_id.clone(),
                reason: format!("fragment_json: {err}"),
            }
        })?;
        let DraftFragment::Route(route) = fragment else {
            continue;
        };
        let template = normalize_path_template(&route.path);
        if !template.is_expressible() {
            continue;
        }
        let normalized = format!("{} {}", route.method.as_str(), template.path);
        identities
            .entry(normalized)
            .or_insert_with(|| (row.task_id.clone(), row.target_key.clone()));
    }
    Ok(identities)
}

/// Rewrite one surface-derived finding for a normalized route back to the
/// stored raw route task, target key, and pointer base.
///
/// Findings for other routes (already raw), schemas, or unknown operations are
/// left untouched.
fn remap_hygiene_finding_to_raw_route(
    finding: &mut HygieneFinding,
    raw_routes: &BTreeMap<String, (String, String)>,
) {
    let Some(target) = finding.task_id.strip_prefix("route:") else {
        return;
    };
    let Some((raw_task_id, raw_target_key)) = raw_routes.get(target) else {
        return;
    };
    let Some((method, path)) = target.split_once(' ') else {
        return;
    };
    let Some((raw_method, raw_path)) = raw_target_key.split_once(' ') else {
        return;
    };
    if !raw_method.eq_ignore_ascii_case(method) {
        return;
    }
    let normalized_base = route_pointer(method, path);
    let raw_base = route_pointer(raw_method, raw_path);
    if finding.pointer == normalized_base {
        finding.pointer = raw_base;
    } else if let Some(suffix) = finding.pointer.strip_prefix(&normalized_base) {
        finding.pointer = format!("{raw_base}{suffix}");
    } else {
        return;
    }
    finding.task_id = raw_task_id.clone();
    finding.target_key = raw_target_key.clone();
    finding.dedup_key = format!("{}|{}|{}", finding.kind, finding.task_id, finding.pointer);
}

impl App {
    /// Run the `vimanam surface` hygiene check using default options.
    pub fn check_default(&self) -> Result<CheckResult, AppError> {
        self.check(&VimanamOptions::default())
    }

    /// Run the `vimanam surface` hygiene check with an explicit spec path.
    ///
    /// Relative `spec` paths resolve against the repository root; the default
    /// `<repo>/openapi.yaml` assembly-on-demand behavior is only used when the
    /// options carry no explicit spec.
    pub fn check_spec(
        &self,
        spec: &Path,
        options: &VimanamOptions,
    ) -> Result<CheckResult, AppError> {
        let mut options = options.clone();
        options.spec = Some(spec.to_path_buf());
        self.check(&options)
    }

    /// Run the `vimanam surface` hygiene check and enqueue requeue tasks.
    ///
    /// # Spec assembly on demand
    ///
    /// When no explicit `spec` is supplied, the target is
    /// `<repo>/openapi.yaml`; if that file is missing, [`App::assemble`] runs
    /// first to produce `openapi.yaml` and `evidence.json`. An explicit
    /// relative spec path resolves against the repository root and must
    /// already exist.
    ///
    /// # Capability degradation
    ///
    /// [`VimanamRunner::detect`] probes `--version` and `surface --help` on
    /// the configured binary (explicit option > `NASCA_VIMANAM_BIN` >
    /// `vimanam` on `PATH`). Capability gating is behavioral: any binary whose
    /// `surface --help` exits 0 with functional output is accepted regardless
    /// of its reported version. A missing binary, a binary without a
    /// functional `surface` subcommand, or a failed surface probe returns
    /// `Ok(CheckResult)` with [`CheckStatus::Degraded`], zero findings, and
    /// zero requeues (the CLI/MCP surfaces exit successfully and report the
    /// warning).
    ///
    /// # Errors
    ///
    /// Surface execution failures (non-zero exit, timeout, spawn error,
    /// invalid or unsupported Contract v2 JSON) return [`AppError::Check`].
    /// Spec assembly/resolution failures propagate as their usual
    /// [`AppError`] variants.
    ///
    /// # Requeue grouping
    ///
    /// One `requeue:<target_key>` task is written per distinct canonical
    /// `route:...` or `schema:...` task affected by findings. The
    /// representative finding is the first in deterministic `(kind, pointer,
    /// detail)` order; its `kind` becomes both `reason` and `hygiene_finding`,
    /// and its pointer/element-kind/expected/observed populate the payload
    /// alongside `canonical_task_id`, `canonical_kind`, and copied canonical
    /// task source spans/schema index (plus schema `source_kind`). Terminal
    /// `done`/`excluded` requeue rows are reopened to `pending` with the lease
    /// cleared; pending and claimed rows preserve status and lease.
    ///
    /// # Normalized surface identity
    ///
    /// The assembled spec uses normalized path templates, so `surface`
    /// findings name `/users/{id}` while the stored task is still
    /// `route:GET /users/:id`. Findings are mapped back to the stored raw
    /// route identity (and pointer base) before requeueing; when several raw
    /// routes normalize to the same operation the lexicographically first
    /// task id is attributed (collision findings still name every route). A
    /// route finding that cannot be mapped to a stored route task is skipped
    /// rather than enqueued as an unanswerable requeue without a canonical row
    /// or source spans, and the same holds for schema findings from a surface
    /// that names no stored schema task.
    pub fn check(&self, options: &VimanamOptions) -> Result<CheckResult, AppError> {
        let repo_root = self
            .repo_root
            .clone()
            .ok_or(AppError::WorkspaceNotOpen { repo_root: None })?;
        self.require_store()?;
        let spec_path = match &options.spec {
            Some(spec) if spec.is_absolute() => spec.clone(),
            Some(spec) => repo_root.join(spec),
            None => repo_root.join(OPENAPI_FILENAME),
        };
        if options.spec.is_none() && !spec_path.exists() {
            self.assemble(false)?;
        }
        if !spec_path.is_file() {
            return Err(AppError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "spec file {} does not exist or is not a regular file",
                    spec_path.display()
                ),
            )));
        }
        let runner = VimanamRunner::new(options.clone());
        let status = runner.detect();
        match status {
            VimanamStatus::Ready { version } => {
                let surface = runner.surface(&spec_path).map_err(AppError::Check)?;
                let mut findings = derive_hygiene_findings(&surface);
                let local_findings = self.type_mismatch_findings()?;
                let path_findings = self.path_parameter_findings()?;
                let semantic_findings = self.semantic_hygiene_findings()?;
                if !local_findings.is_empty()
                    || !path_findings.is_empty()
                    || !semantic_findings.is_empty()
                {
                    findings.extend(local_findings);
                    findings.extend(path_findings);
                    findings.extend(semantic_findings);
                }
                // The assembled spec uses normalized path templates; map each
                // surface finding back to the stored raw route task so its
                // requeue answers a real task row with source spans.
                let raw_routes = {
                    let store = self.require_store()?;
                    raw_route_identities(&store.list_verified_fragments()?)?
                };
                for finding in &mut findings {
                    remap_hygiene_finding_to_raw_route(finding, &raw_routes);
                }
                // A route or schema finding that still has no stored task (for
                // example a surface checked from an external spec) cannot be
                // answered: skip it instead of enqueueing a requeue without a
                // canonical row or source spans.
                let canonical_task_ids: BTreeSet<String> = {
                    let store = self.require_store()?;
                    let mut ids = BTreeSet::new();
                    for kind in [TaskKind::Route, TaskKind::Schema] {
                        ids.extend(
                            store
                                .list_tasks(Some(kind), None)?
                                .into_iter()
                                .map(|task| task.id),
                        );
                    }
                    ids
                };
                findings.retain(|finding| {
                    !(finding.task_id.starts_with("route:")
                        || finding.task_id.starts_with("schema:"))
                        || canonical_task_ids.contains(&finding.task_id)
                });
                normalize_hygiene_findings(&mut findings);
                let store_path = self.require_store()?.path().to_path_buf();
                let requeues_enqueued = enqueue_hygiene_requeues(&store_path, &findings)?;
                Ok(CheckResult {
                    status: CheckStatus::Ready,
                    version: Some(version),
                    findings,
                    requeues_enqueued,
                    spec_path,
                    file_sha256: Some(surface.file_sha256),
                })
            }
            degraded => {
                let version = degraded.version().map(str::to_owned);
                let reason = degraded
                    .degradation_reason()
                    .unwrap_or_else(|| "vimanam unavailable".to_owned());
                Ok(CheckResult {
                    status: CheckStatus::Degraded { reason },
                    version,
                    findings: Vec::new(),
                    requeues_enqueued: 0,
                    spec_path,
                    file_sha256: None,
                })
            }
        }
    }

    /// Derive sorted `type-mismatch` hygiene findings from stored verified
    /// schema fragments against their canonical schema task property metadata.
    ///
    /// Read-only: nothing is requeued. Both [`App::report`]'s
    /// `type_mismatches` section and [`App::check`] use this derivation;
    /// [`App::submit_fragment`] enqueues the same findings at submit time.
    pub fn type_mismatch_findings(&self) -> Result<Vec<HygieneFinding>, AppError> {
        let store = self.require_store()?;
        let mut findings: Vec<HygieneFinding> = stored_type_mismatches(store)?
            .iter()
            .map(type_mismatch_finding)
            .collect();
        normalize_hygiene_findings(&mut findings);
        Ok(findings)
    }

    /// Derive sorted semantic-check hygiene findings (issue #101) from stored
    /// verified fragments: nullability and rename findings for schemas,
    /// status-code and request/response-swap findings for routes.
    ///
    /// Read-only: nothing is requeued. [`App::report`]'s `semantic_findings`
    /// section and [`App::check`] use this derivation; [`App::submit_fragment`]
    /// enqueues the same findings at submit time.
    pub fn semantic_hygiene_findings(&self) -> Result<Vec<HygieneFinding>, AppError> {
        let mut findings: Vec<HygieneFinding> = self
            .stored_semantic_findings()?
            .iter()
            .map(semantic_finding_to_hygiene)
            .collect();
        normalize_hygiene_findings(&mut findings);
        Ok(findings)
    }

    /// Read-only semantic findings over stored verified fragments,
    /// deterministically ordered.
    pub(super) fn stored_semantic_findings(&self) -> Result<Vec<SemanticFinding>, AppError> {
        let store = self.require_store()?;
        let metadata_by_task = schema_property_metadata_by_task(store)?;
        let tasks = store.list_tasks(None, None)?;
        let tasks_by_id: BTreeMap<&str, &Task> =
            tasks.iter().map(|task| (task.id.as_str(), task)).collect();
        let repo_root = self.repo_root.clone();
        let combined_rules = repo_root.as_deref().map(detected_anchor_rules);

        let mut findings = Vec::new();
        // Handler source files are read once per report, not once per route.
        let mut source_cache: BTreeMap<String, Option<String>> = BTreeMap::new();
        for row in &store.list_verified_fragments()? {
            let fragment: DraftFragment =
                serde_json::from_str(&row.fragment_json).map_err(|err| {
                    AppError::InvalidStoredFragment {
                        task_id: row.task_id.clone(),
                        reason: format!("fragment_json: {err}"),
                    }
                })?;
            match fragment {
                DraftFragment::Schema(schema) => {
                    let Some(metadata) = metadata_by_task.get(&row.task_id) else {
                        continue;
                    };
                    findings.extend(check_fragment(FragmentCheckInput::Schema {
                        schema: &schema,
                        property_metadata: metadata,
                    }));
                }
                DraftFragment::Route(route) => {
                    let task = tasks_by_id.get(row.task_id.as_str()).copied();
                    let status_evidence = task.and_then(|task| {
                        let rules = combined_rules.as_ref()?;
                        let repo_root = repo_root.as_deref()?;
                        route_status_evidence(repo_root, task, rules, &mut source_cache)
                    });
                    let derives = task.map(route_schema_derive_shapes).unwrap_or_default();
                    findings.extend(check_fragment(FragmentCheckInput::Route {
                        route: &route,
                        status_evidence: status_evidence.as_ref(),
                        derives: &derives,
                    }));
                }
            }
        }
        normalize_semantic_findings(&mut findings);
        Ok(findings)
    }

    /// Derive sorted path-template hygiene findings from stored verified route
    /// fragments (issue #99): unexpressible path forms, missing/undeclared/
    /// duplicate `in: path` parameters.
    ///
    /// Read-only: nothing is requeued. [`App::assemble_into_with_options`]
    /// derives the same findings, skips the affected operations, and enqueues
    /// their requeues; [`App::check`] appends these findings to its ready
    /// vimanam findings so the hygiene loop sees them even when the operations
    /// were skipped from the assembled spec.
    pub fn path_parameter_findings(&self) -> Result<Vec<HygieneFinding>, AppError> {
        let store = self.require_store()?;
        let rows = store.list_verified_fragments()?;
        let mut findings: Vec<HygieneFinding> = stored_path_findings(&rows)?;
        normalize_hygiene_findings(&mut findings);
        Ok(findings)
    }

    /// Re-verify every stored kept element against the working tree without
    /// writing any store rows, drops, requeues, or output files.
    ///
    /// Stale citations are reported in [`VerifyResult::stale`] with their
    /// exact drop reason and bounded old/new source excerpts. Elements whose
    /// exact cited snippet still appears at another line in the same file are
    /// treated as relocated: their citation is updated in the returned plan
    /// (applied only by `assemble`) and any `observed:N` grade resets to
    /// `cited`, reported in [`VerifyResult::observed_resets`]. Affected
    /// canonical tasks and their `requeue:<target_key>` ids are listed in
    /// `requeued_tasks`/`requeue_task_ids`.
    pub fn verify(&self) -> Result<VerifyResult, AppError> {
        let repo_root = self
            .repo_root
            .clone()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?;
        let store = self.require_store()?;
        let report = reverify_stored_rows(store, &repo_root)?;
        let completeness = derive_completeness(
            &store.list_tasks(None, None)?,
            &store.list_verified_fragments()?,
            &store.list_probe_runs()?,
            store.get_meta()?.as_ref(),
        );
        Ok(VerifyResult {
            completeness: completeness.summary(),
            ..report.verify
        })
    }
}
