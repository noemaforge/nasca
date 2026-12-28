use super::assemble::{DropSummary, FragmentEvidence, KeptElementRecord};
use super::check::{
    enqueue_hygiene_requeues_tx, normalize_hygiene_findings, route_schema_derive_shapes,
    route_status_evidence, semantic_finding_to_hygiene, type_mismatch_finding,
};
use super::dependencies::derive_dependencies;
use super::error::AppError;
use super::payload_types::{CLAIM_PRIORITY_KINDS, NASCA_VERSION, PayloadError, TaskSourceSpans};
use super::proposals::{
    build_proposed_elements, enum_mismatch, stored_schema_source_kind_and_spans,
    verify_proposed_elements,
};
use super::refresh::{REASON_REMOVED_SINCE, task_excluded_reason};
use super::report::detected_anchor_rules;
use super::task_builders::{
    TaskPayload, build_claim_payload_with_schema_index, schema_index_from_verified_fragments,
    verified_fragment_from_draft_with_provenance,
};
use super::types::{NextBatch, TaskCounts};
use super::workspace::{App, git_head};
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::core::fragment::{DraftFragment, FragmentKind, SourceKind};
use crate::io::citation_reader::CitationReader;
use crate::io::store::{
    DEFAULT_LEASE_TTL_SECS, DropRecord, StoreError, TaskKind, TaskStatus, format_timestamp,
    parse_timestamp, unix_now,
};
use crate::io::vimanam::HygieneFinding;
use crate::semantic_checks::SemanticFinding;
use crate::semantic_checks::{FragmentCheckInput, check_fragment};
use crate::type_mismatch::{TypeMismatch, derive_type_mismatches};

/// Structured result of [`App::renew`]: refreshed lease metadata for every
/// task still claimed under the claim id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenewResult {
    /// Renewed claim id.
    pub claim_id: String,
    /// Tasks still claimed under the claim id, in insertion order.
    pub task_ids: Vec<String>,
    /// Refreshed claim timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub claimed_at: String,
    /// Lease TTL now recorded on the tasks (seconds).
    pub lease_ttl_secs: i64,
    /// Updated lease expiry (`YYYY-MM-DDTHH:MM:SSZ`).
    pub lease_expires_at: String,
}

/// Structured result of [`App::submit`] / [`App::submit_fragment`].
///
/// Accounting conservation: `proposed == kept + dropped` (field `proposed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitResult {
    /// Canonical task id the fragment answers (`schema:<name>` or
    /// `route:<METHOD> <path>`).
    pub task_id: String,
    /// Claim id under which the submission completed its task.
    pub claim_id: String,
    /// Fragment kind.
    pub kind: FragmentKind,
    /// Canonical target key.
    pub target_key: String,
    /// Total number of proposed elements (`kept + dropped`).
    pub proposed: usize,
    /// Number of kept elements stored in the verified fragment.
    pub kept: usize,
    /// Number of dropped elements appended to `drops`.
    pub dropped: usize,
    /// Status of the submitted task after this submission: `"done"` when
    /// `dropped == 0` (the lease completed), or `"claimed"` when
    /// `dropped > 0` (the task stays claimed under the same `claim_id` and
    /// lease so a corrected fragment can be resubmitted; the partial
    /// verified fragment and drops were still stored).
    pub task_status: String,
    /// Lease expiry after this submission's `claimed_at` refresh
    /// (`YYYY-MM-DDTHH:MM:SSZ`), computed with the task's persisted lease.
    #[serde(default)]
    pub lease_expires_at: String,
    /// Kept elements with their pointer, kind, evidence grade, and citation.
    pub kept_elements: Vec<KeptElementRecord>,
    /// Dropped elements with their pointer, kind, exact reason, and citation.
    pub drops: Vec<DropSummary>,
    /// Report-only schema property type/requiredness mismatches against the
    /// canonical task's adapter metadata. Omitted from JSON when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_mismatches: Vec<TypeMismatch>,
    /// Report-only semantic consistency findings (nullability, renames,
    /// status codes, request/response swaps) for this submission. Omitted
    /// from JSON when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub semantic_findings: Vec<SemanticFinding>,
}

impl App {
    /// Claim the next batch of tasks using the default five-minute lease and
    /// the system clock.
    ///
    /// With `kind = None`, schema tasks are claimed before routes, and routes
    /// before requeues (see [`App`] docs). The claim is strict-wave, not a
    /// cross-kind max-fill: the first priority kind with a claimable task
    /// supplies the whole batch (up to `batch`), even when fewer than `batch`
    /// tasks exist in that wave. Callers that want a mixed, full batch can
    /// issue separate `next(Some(kind), batch)` calls per kind.
    ///
    /// If any claimed task's payload fails validation, the whole claim batch
    /// is released back to `pending` (via [`Store::release_claim`]) before the
    /// error is returned, so a valid co-claimed task is immediately claimable
    /// again rather than waiting for lease expiry.
    pub fn next(&mut self, kind: Option<TaskKind>, batch: usize) -> Result<NextBatch, AppError> {
        self.next_with_lease(kind, batch, DEFAULT_LEASE_TTL_SECS)
    }

    /// Claim the next batch of tasks using an explicit lease TTL (seconds,
    /// bounded to `1..=86400`) and the system clock.
    pub fn next_with_lease(
        &mut self,
        kind: Option<TaskKind>,
        batch: usize,
        lease_ttl_secs: i64,
    ) -> Result<NextBatch, AppError> {
        self.next_at(kind, batch, lease_ttl_secs, unix_now())
    }

    /// Claim the next batch of tasks with an explicit lease TTL and clock for
    /// deterministic tests.
    pub fn next_at(
        &mut self,
        kind: Option<TaskKind>,
        batch: usize,
        lease_ttl_secs: i64,
        now_secs: i64,
    ) -> Result<NextBatch, AppError> {
        let store = self.require_store_mut()?;
        let claim = match kind {
            Some(kind) => store.claim_batch_at(Some(kind), batch, lease_ttl_secs, now_secs)?,
            None => {
                let mut first_empty = None;
                let mut found = None;
                for priority in CLAIM_PRIORITY_KINDS {
                    let candidate =
                        store.claim_batch_at(Some(priority), batch, lease_ttl_secs, now_secs)?;
                    if !candidate.tasks.is_empty() {
                        found = Some(candidate);
                        break;
                    }
                    if first_empty.is_none() {
                        first_empty = Some(candidate);
                    }
                }
                found
                    .or(first_empty)
                    .expect("claim priority list always yields a batch")
            }
        };

        let fragments = store.list_verified_fragments()?;
        let fresh_index = schema_index_from_verified_fragments(&fragments);
        let override_index = if fresh_index.is_empty() {
            None
        } else {
            Some(fresh_index.as_slice())
        };
        let lease_expires_at = format_timestamp(now_secs.saturating_add(lease_ttl_secs));

        let mut tasks = Vec::with_capacity(claim.tasks.len());
        for task in &claim.tasks {
            let mut payload = match build_claim_payload_with_schema_index(
                task,
                &claim.claim_id,
                override_index,
            ) {
                Ok(payload) => payload,
                Err(err) => {
                    store.release_claim(&claim.claim_id)?;
                    return Err(err.into());
                }
            };
            payload.lease_ttl_secs = Some(lease_ttl_secs);
            payload.lease_expires_at = Some(lease_expires_at.clone());
            tasks.push(payload);
        }

        let remaining_counts = TaskCounts {
            schema: store
                .list_tasks(Some(TaskKind::Schema), Some(TaskStatus::Pending))?
                .len(),
            route: store
                .list_tasks(Some(TaskKind::Route), Some(TaskStatus::Pending))?
                .len(),
            requeue: store
                .list_tasks(Some(TaskKind::Requeue), Some(TaskStatus::Pending))?
                .len(),
            total: 0,
        };
        let remaining_counts = TaskCounts {
            total: remaining_counts.schema + remaining_counts.route + remaining_counts.requeue,
            ..remaining_counts
        };

        Ok(NextBatch {
            claim_id: claim.claim_id,
            lease_expires_at: if tasks.is_empty() {
                None
            } else {
                Some(lease_expires_at)
            },
            tasks,
            remaining_counts,
        })
    }

    /// Renew an active claim: refresh `claimed_at` for every task still
    /// claimed under `claim_id` using the system clock, optionally replacing
    /// their lease TTL with `lease_ttl_secs` (`Some(n)` bounded to
    /// `1..=86400`; `None` keeps the persisted per-task lease).
    pub fn renew(
        &mut self,
        claim_id: &str,
        lease_ttl_secs: Option<i64>,
    ) -> Result<RenewResult, AppError> {
        self.renew_at(claim_id, lease_ttl_secs, unix_now())
    }

    /// [`App::renew`] with an explicit clock for deterministic tests.
    pub fn renew_at(
        &mut self,
        claim_id: &str,
        lease_ttl_secs: Option<i64>,
        now_secs: i64,
    ) -> Result<RenewResult, AppError> {
        let store = self.require_store_mut()?;
        let renewal = store
            .renew_claim_at(claim_id, lease_ttl_secs, now_secs)
            .map_err(AppError::from)?;
        Ok(RenewResult {
            claim_id: renewal.claim_id,
            task_ids: renewal.task_ids,
            claimed_at: renewal.claimed_at,
            lease_ttl_secs: renewal.lease_ttl_secs,
            lease_expires_at: renewal.lease_expires_at,
        })
    }

    /// Submit one `DraftFragment` as a JSON payload for a claimed task.
    ///
    /// `payload` is the blueprint §5 JSON (either a `schema` or a `route`
    /// variant, or an error for any other `kind`). The payload is parsed,
    /// validated, and run through the full citation gate; see
    /// [`App::submit_fragment`] for the semantics.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Json`] when the payload is not valid JSON or uses
    /// an unknown fragment `kind`, and [`AppError::Payload`] when it fails
    /// contract validation. Nothing is mutated before the payload parses,
    /// validates, and answers a task claimed under `claim_id`.
    pub fn submit(&mut self, claim_id: &str, payload: &str) -> Result<SubmitResult, AppError> {
        let fragment: DraftFragment = serde_json::from_str(payload)?;
        self.submit_fragment(claim_id, &fragment)
    }

    /// Submit a `DraftFragment` using an explicit clock (`now_secs`) for
    /// deterministic lease-refresh tests.
    pub fn submit_fragment_at(
        &mut self,
        claim_id: &str,
        fragment: &DraftFragment,
        now_secs: i64,
    ) -> Result<SubmitResult, AppError> {
        self.submit_fragment_inner(claim_id, fragment, now_secs)
    }

    /// Submit a validated `DraftFragment` for a task claimed under
    /// `claim_id`, verify every citation, and store the kept fragment, drops,
    /// and — only when every element passed — the task completion atomically.
    ///
    /// # Claim resolution
    ///
    /// `claim_id` is **required**: submission completes a lease. The fragment
    /// must answer its canonical task row (`schema:<name>` for a schema
    /// fragment, `route:<METHOD> <path>` for a route fragment) with a
    /// matching `kind` and `target_key`. That canonical task row must exist
    /// (otherwise [`AppError::TaskNotFound`] is returned before any requeue
    /// resolution). When the canonical task is currently claimed under
    /// `claim_id`, the submission completes it. Otherwise (typically because
    /// a probe mismatch or hygiene finding requeued an already-`done`
    /// target) the submission completes the earliest requeue task claimed
    /// under `claim_id` with the same `target_key`, and the verified fragment
    /// row is **updated in place** under the canonical task id. The fragment
    /// row, its `evidence_json`, and every `drops` row appended by a requeue
    /// submission remain attributed to the **canonical** task id (the
    /// fragment's `task_id`); only the completed task lease belongs to the
    /// requeue task. If no matching claimed task exists the submission fails
    /// with [`AppError::TaskNotClaimed`] before any verification or mutation.
    /// A canonical task retired by `nasca refresh` (`excluded` with reason
    /// `removed_since`) is refused with [`AppError::TaskRetired`] before
    /// claim resolution, so a claimed requeue row cannot resurrect a target
    /// that no longer exists in source.
    ///
    /// # Source-kind authority
    ///
    /// For a schema fragment, `source_kind` is resolved from the claimed
    /// canonical task's stored [`TaskPayload::Schema`]
    /// (`SchemaTaskPayload.source_kind`), never trusted from the submitted
    /// fragment. A submitted `SchemaFragment.source_kind` that disagrees is
    /// rejected with [`AppError::SourceKindMismatch`] before verification or
    /// any mutation, so an LLM draft cannot claim the deterministic-static
    /// citation exemption.
    ///
    /// # Verification
    ///
    /// Anchor rules come from [`AdapterRegistry::anchor_rules`] over the
    /// built-in adapters that detect this repository (a repository no adapter
    /// detects gets the documented empty policy, which fails closed for
    /// framework-symbol anchors). Each element is verified with
    /// [`CitationReader::verify_element_citation`]
    /// (Rust/Python language selection by file extension). Two element
    /// shapes have no stable code anchor and are verified for rules 1–4 only
    /// (repo confinement, range, span cap, snippet): an inline request body
    /// (its inline fields are anchored individually) and a `default`/`NXX`
    /// response status key (there is no canonical token for a catch-all
    /// status; exact status codes anchor normally). Descriptions are gated on
    /// their parent element's verification and kept as `inferred` only when
    /// the parent passed. The handler citation is supporting context carried
    /// by the contract (shape-validated, returned by `next`) and is not a
    /// separately gated element.
    ///
    /// # Conservation
    ///
    /// `proposed == kept + dropped` always holds: every flattened element is
    /// either kept (stored in `evidence_json` and counted in
    /// `kept_element_count`) or dropped (appended to `drops` with its exact
    /// [`DropReason`]) — never both, never neither.
    ///
    /// # Drop handling and task status
    ///
    /// A submission with `dropped == 0` completes the lease: the task is
    /// marked `done` and [`SubmitResult::task_status`] reports `"done"`. A
    /// submission with `dropped > 0` does **not** complete the lease: the
    /// partial verified fragment (upserted under the canonical task id,
    /// replacing any previous draft) and every drop are still stored — so no
    /// evidence is lost — but the task stays `claimed` under the same
    /// `claim_id` and lease, and `task_status` reports `"claimed"`. Every
    /// submission under a valid claim refreshes `claimed_at` to the submission
    /// time using the task's persisted lease TTL (including drop-heavy
    /// submissions), so a fix-and-resubmit loop extends the lease and
    /// [`SubmitResult::lease_expires_at`] reports the new expiry. This keeps
    /// the retry loop usable: the agent fixes the cited citations and
    /// resubmits the corrected fragment with the **same** `claim_id` without
    /// re-claiming (a fresh `nasca_next` would fail with
    /// [`AppError::TaskNotClaimed`], since the task is no longer pending). If
    /// the agent dies mid-retry or drafts too long, the ordinary stale-lease
    /// reclaim resets the task to `pending` for the next claimer (or the
    /// agent can heartbeat with [`App::renew`]). Assembling a workspace that
    /// still holds such partial fragments is safe and documented: stored
    /// drafts are pruned to the kept pointer set, so dropped elements never
    /// reach `openapi.yaml`/`evidence.json` (see [`App::assemble_into`]).
    ///
    /// # Atomicity
    ///
    /// The verified-fragment upsert, drop appends, the task-status change
    /// (completion for clean submissions, lease verification for drop-heavy
    /// ones, and canonical-or-requeue task resolution), and any report-only
    /// `type-mismatch` requeue enqueue commit in one transaction; a wrong or
    /// stale claim or a commit failure rolls everything back so no fragment
    /// row, drop row, task state, or requeue row changes.
    pub fn submit_fragment(
        &mut self,
        claim_id: &str,
        fragment: &DraftFragment,
    ) -> Result<SubmitResult, AppError> {
        self.submit_fragment_inner(claim_id, fragment, unix_now())
    }

    fn submit_fragment_inner(
        &mut self,
        claim_id: &str,
        fragment: &DraftFragment,
        now_secs: i64,
    ) -> Result<SubmitResult, AppError> {
        fragment.validate()?;
        let repo_root = self
            .repo_root
            .clone()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?;
        let task_id = fragment.task_id().to_owned();
        let target_key = fragment.target_key();
        let fragment_kind = fragment.kind();
        let expected_task_kind = match fragment_kind {
            FragmentKind::Schema => TaskKind::Schema,
            FragmentKind::Route => TaskKind::Route,
        };

        // Resolve which claimed task row this submission completes, before
        // touching any file or table. The canonical task row must exist:
        // a requeue updates an existing canonical fragment/task, it never
        // invents one.
        let (canonical_task, submit_task_id) = {
            let store = self.require_store()?;
            let Some(canonical) = store.get_task(&task_id)? else {
                return Err(AppError::TaskNotFound { task_id });
            };
            if canonical.kind != expected_task_kind || canonical.target_key != target_key {
                return Err(AppError::Payload(PayloadError::InvalidPayload {
                    task_id: task_id.clone(),
                    reason: format!(
                        "task {task_id:?} is kind {} with target {:?} but the submitted \
                         {} fragment has target {target_key:?}",
                        canonical.kind.as_str(),
                        canonical.target_key,
                        fragment_kind.as_str()
                    ),
                }));
            }
            // A retired target no longer exists in source: refuse before claim
            // resolution so an in-flight requeue submission cannot resurrect it.
            if canonical.status == TaskStatus::Excluded
                && task_excluded_reason(&canonical).as_deref() == Some(REASON_REMOVED_SINCE)
            {
                return Err(AppError::TaskRetired {
                    task_id: task_id.clone(),
                    reason: REASON_REMOVED_SINCE.to_owned(),
                });
            }
            let canonical_claimed = canonical.status == TaskStatus::Claimed
                && canonical.claim_id.as_deref() == Some(claim_id);
            let submit_task_id = if canonical_claimed {
                task_id.clone()
            } else {
                // A requeued target: complete the earliest requeue task
                // claimed under this claim for the same target key.
                let requeue = store
                    .list_tasks(Some(TaskKind::Requeue), Some(TaskStatus::Claimed))?
                    .into_iter()
                    .find(|task| {
                        task.claim_id.as_deref() == Some(claim_id) && task.target_key == target_key
                    });
                match requeue {
                    Some(task) => task.id,
                    None => {
                        return Err(AppError::TaskNotClaimed {
                            task_id,
                            claim_id: claim_id.to_owned(),
                            status: canonical.status.as_str().to_owned(),
                        });
                    }
                }
            };
            (canonical, submit_task_id)
        };
        // Dependency derivation reads only the claimed canonical task's stored
        // metadata (adapter-recorded spans), never arbitrary source (#103).
        let canonical_payload = canonical_task
            .payload_json
            .as_deref()
            .and_then(|raw| TaskPayload::from_json(raw).ok());

        // Schema source kind is authoritative from the claimed task's stored
        // payload, never from the submitted fragment: an LLM-drafted schema
        // must not be able to self-declare `deterministic_static` and bypass
        // the citation gate.
        let (schema_source_kind, schema_source_spans) = match fragment {
            DraftFragment::Schema(schema) => {
                let (claimed, spans) = stored_schema_source_kind_and_spans(&canonical_task)?;
                if schema.source_kind != claimed {
                    return Err(AppError::SourceKindMismatch {
                        task_id,
                        expected: claimed,
                        submitted: schema.source_kind,
                    });
                }
                if let Some(reason) = enum_mismatch(schema, &spans.enum_values) {
                    return Err(AppError::EnumMismatch { task_id, reason });
                }
                (Some(claimed), spans)
            }
            DraftFragment::Route(_) => (None, TaskSourceSpans::default()),
        };

        // Citation gate: combined anchor rules over the built-in adapters
        // that detect this repository, via `AdapterRegistry::anchor_rules`.
        // A repository no built-in adapter detects gets the empty policy,
        // which fails closed for framework-symbol anchors (explicit numeric
        // status codes still anchor).
        let reader = CitationReader::new(&repo_root)?;
        let combined_rules = detected_anchor_rules(&repo_root);

        // Phase 1 report-only semantic checks (issue #101): nullability and
        // renames for schemas, status codes and request/response swaps for
        // routes. Nothing is dropped; findings are reported and requeue the
        // affected canonical task below together with #89's type mismatches.
        let semantic_findings = match fragment {
            DraftFragment::Schema(schema)
                if schema_source_kind == Some(SourceKind::DeterministicStatic) =>
            {
                check_fragment(FragmentCheckInput::Schema {
                    schema,
                    property_metadata: &schema_source_spans.property_metadata,
                })
            }
            DraftFragment::Route(route) => {
                let status_evidence = route_status_evidence(
                    &repo_root,
                    &canonical_task,
                    &combined_rules,
                    &mut BTreeMap::new(),
                );
                let derives = route_schema_derive_shapes(&canonical_task);
                check_fragment(FragmentCheckInput::Route {
                    route,
                    status_evidence: status_evidence.as_ref(),
                    derives: &derives,
                })
            }
            _ => Vec::new(),
        };

        // Phase 1 report-only type comparison (issue #89): compare the
        // drafted schema properties with the adapter metadata read from the
        // claimed task payload. Nothing is dropped; mismatches are reported
        // and requeue the schema task below.
        let type_mismatches = match fragment {
            DraftFragment::Schema(schema)
                if schema_source_kind == Some(SourceKind::DeterministicStatic) =>
            {
                derive_type_mismatches(
                    &schema.name,
                    &schema.properties,
                    &schema_source_spans.property_metadata,
                )
            }
            _ => Vec::new(),
        };
        let mut hygiene_findings: Vec<HygieneFinding> =
            type_mismatches.iter().map(type_mismatch_finding).collect();
        hygiene_findings.extend(semantic_findings.iter().map(semantic_finding_to_hygiene));
        normalize_hygiene_findings(&mut hygiene_findings);

        let rules = combined_rules.rules();
        let proposed = build_proposed_elements(fragment, schema_source_kind, &schema_source_spans);
        let proposed_count = proposed.len();
        let (kept, dropped) = verify_proposed_elements(&reader, &rules, &task_id, &proposed);
        let kept_count = kept.len();
        let dropped_count = dropped.len();
        debug_assert_eq!(
            proposed_count,
            kept_count + dropped_count,
            "citation-gate conservation violated for task {task_id:?}"
        );

        // Record the declared dependency set for each kept element from the
        // claimed task's metadata. The verified `$ref` index is recomputed at
        // submit time like `next` does, so a schema verified since discovery
        // still resolves. Kept elements with no derivable entry keep the
        // backward-compatible empty/unknown set.
        let fresh_schema_index = {
            let store = self.require_store()?;
            schema_index_from_verified_fragments(&store.list_verified_fragments()?)
        };
        let dependency_sets =
            derive_dependencies(fragment, canonical_payload.as_ref(), &fresh_schema_index);
        let kept_elements: Vec<KeptElementRecord> = kept
            .iter()
            .map(|element| {
                let mut record = KeptElementRecord::from_verified(element);
                if let Some(dependencies) = dependency_sets.get(&element.pointer) {
                    record.depends_on = dependencies.depends_on.clone();
                    record.dependency_status = Some(dependencies.status);
                }
                record
            })
            .collect();
        let drops: Vec<DropSummary> = dropped.iter().map(DropSummary::from_dropped).collect();

        // Atomic store: fragment upsert + drop appends + claim-checked task
        // completion, all-or-nothing.
        let now = format_timestamp(now_secs);
        let evidence = FragmentEvidence {
            task_id: task_id.clone(),
            kind: fragment_kind.as_str().to_owned(),
            target_key: target_key.clone(),
            kept: kept_elements.clone(),
        };
        let row = verified_fragment_from_draft_with_provenance(
            fragment,
            serde_json::to_string(&evidence)?,
            kept_count,
            now.clone(),
            git_head(&repo_root),
            NASCA_VERSION,
            now.clone(),
        )?;
        let drop_records: Vec<DropRecord> = dropped
            .into_iter()
            .map(|dropped| dropped.into_drop_record(now.clone()))
            .collect();
        // A drop-heavy submission does NOT complete the lease: the partial
        // verified fragment and its drops are still stored atomically (so no
        // evidence is lost), but the task stays claimed under the same
        // claim_id so the agent can resubmit a corrected fragment without
        // re-claiming, and a stale-lease reclaim recovers the task to
        // `pending` if the agent dies mid-retry. Only a clean submission
        // (`dropped == 0`) marks the task done.
        let complete = dropped_count == 0;
        let store = self.require_store_mut()?;
        // Everything commits or rolls back together: the verified-fragment
        // upsert, drop appends, claim-checked task status/lease update (the
        // canonical task for a direct submission or the completed requeue task
        // for a requeued target), and any report-only `type-mismatch` requeue
        // enqueue.
        let lease_expires_at = store.with_transaction(|tx| {
            let task = tx
                .get_task(&submit_task_id)?
                .filter(|task| {
                    task.status == TaskStatus::Claimed && task.claim_id.as_deref() == Some(claim_id)
                })
                .ok_or_else(|| {
                    StoreError::InvalidValue(format!(
                        "task {submit_task_id:?} is not claimed by {claim_id:?}"
                    ))
                })?;
            let anchor = task
                .claimed_at
                .as_deref()
                .and_then(parse_timestamp)
                .map_or(now_secs, |claimed| now_secs.max(claimed));
            let lease_expires_at = format_timestamp(anchor.saturating_add(task.lease_secs));
            tx.upsert_verified_fragment(&row)?;
            for drop in &drop_records {
                tx.append_drop(drop)?;
            }
            if complete {
                if !tx.mark_done_for_claim(&submit_task_id, claim_id)? {
                    return Err(StoreError::InvalidValue(format!(
                        "task {submit_task_id:?} is not claimed by {claim_id:?}"
                    )));
                }
            } else if !tx.claim_held(&submit_task_id, claim_id)? {
                return Err(StoreError::InvalidValue(format!(
                    "task {submit_task_id:?} is not claimed by {claim_id:?}"
                )));
            }
            tx.refresh_claim_lease(claim_id, now_secs)?;
            if !hygiene_findings.is_empty() {
                enqueue_hygiene_requeues_tx(tx, &hygiene_findings)?;
            }
            Ok(lease_expires_at)
        })?;

        Ok(SubmitResult {
            task_id,
            claim_id: claim_id.to_owned(),
            kind: fragment_kind,
            target_key,
            proposed: proposed_count,
            kept: kept_count,
            dropped: dropped_count,
            task_status: if complete {
                TaskStatus::Done.as_str().to_owned()
            } else {
                TaskStatus::Claimed.as_str().to_owned()
            },
            lease_expires_at,
            kept_elements,
            drops,
            type_mismatches,
            semantic_findings,
        })
    }
}
