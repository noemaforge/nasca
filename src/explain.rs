//! Provenance explanation for one operation, schema, property, task, or drop
//! (issue #109).
//!
//! `nasca explain TARGET` and the `nasca_explain` MCP tool answer "why does
//! this element have this evidence grade", "why was this element dropped", and
//! "why is this task in this state" from the stored workspace state only:
//! `tasks` rows and payloads (including persisted hygiene/semantic/type
//! findings in requeue payloads), `verified_fragments` drafts and kept-element
//! evidence, the append-only `drops` log, `probe_runs` summaries, and the
//! derived completeness report. Source files are never read: a citation's
//! snippet is quoted from the stored citation itself.
//!
//! # Target resolution
//!
//! [`ExplainQuery::target`] accepts one of:
//!
//! - a canonical RFC 6901 pointer, for example
//!   `/paths/GET ~1api~1runs/responses/200` or
//!   `/components/schemas/User/properties/email` (a prefix matches the element
//!   and everything beneath it; `/paths/GET /api/runs` is accepted as a
//!   lenient spelling when the route key is known);
//! - a route key, `GET /api/runs`;
//! - a schema name or property path, `User`, `User.email`, or `schema User`;
//! - a task id, `route:GET /api/runs`, `schema:User`, or `requeue:GET /api/runs`;
//! - optionally narrowed by an element kind filter ([`ExplainQuery::element_kind`]).
//!
//! Resolution is data-driven and deterministic: every interpretation is tried
//! against stored rows, matches are unioned, and an unresolved target lists up
//! to three nearest stored names as suggestions.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::app::{FragmentEvidence, KeptElementRecord, RequeuePayload, TaskPayload};
use crate::completeness::{CompletenessReport, CompletenessRow};
use crate::core::dependency::Dependency;
use crate::core::discovery::Method;
use crate::core::evidence::ElementKind;
use crate::core::fragment::{Citation, DraftFragment};
use crate::io::pointer::{
    append_token, emitted_path, flatten_fragment, route_pointer, schema_pointer, stored_spellings,
    unescape_token,
};
use crate::io::probe_runner::{ProbeRunSummary, canonical_step_path, canonical_stored_path};
use crate::io::store::{
    DropRecord, Meta, ProbeRun, Task, TaskKind, VerifiedFragment, timestamp_plus_secs,
};

/// Evidence stage: derived deterministically by an adapter (`static`).
pub const STAGE_ADAPTER: &str = "adapter";
/// Evidence stage: verified citation from a submitted draft (`cited`).
pub const STAGE_DRAFT: &str = "draft";
/// Evidence stage: confirmed by a live probe (`observed:n`).
pub const STAGE_PROBE: &str = "probe";
/// Evidence stage: inferred description under a verified parent (`inferred`).
pub const STAGE_INFERRED: &str = "inferred";
/// Evidence stage: grade spelling not recognized.
pub const STAGE_UNKNOWN: &str = "unknown";

/// Verification state: fragment verified at the workspace's pinned commit.
pub const VERIFICATION_FRESH: &str = "fresh";
/// Verification state: fragment verified at a different commit than the pin.
pub const VERIFICATION_STALE: &str = "stale";
/// Verification state: no commit provenance recorded.
pub const VERIFICATION_UNKNOWN: &str = "unknown";

/// One explanation query.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExplainQuery {
    /// Target spelling (pointer, route key, schema/property, or task id).
    pub target: String,
    /// Optional element-kind filter applied to evidence, drops, and findings.
    pub element_kind: Option<ElementKind>,
}

impl ExplainQuery {
    /// Construct a query for `target` with no kind filter.
    #[must_use]
    pub fn new(target: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            element_kind: None,
        }
    }

    /// Narrow the query to one element kind.
    #[must_use]
    pub fn with_element_kind(mut self, kind: ElementKind) -> Self {
        self.element_kind = Some(kind);
        self
    }
}

/// Everything stored state contributes to one explanation.
pub struct ExplainInputs<'a> {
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

/// Summary of the task that owns an explained element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSummary {
    /// Canonical task id.
    pub task_id: String,
    /// Task kind (`schema`, `route`, `requeue`).
    pub kind: String,
    /// Canonical target key.
    pub target_key: String,
    /// Lifecycle status (`pending`, `claimed`, `done`, `excluded`).
    pub status: String,
    /// Active claim id, when claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_id: Option<String>,
    /// Claim timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<String>,
    /// Lease TTL recorded on the task (seconds).
    pub lease_ttl_secs: i64,
    /// `claimed_at + lease_ttl_secs`, when both are known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<String>,
    /// Discovery source (`adapter_static`, `agent_registered`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_source: Option<String>,
    /// Route transport (`http`, `sse`, `websocket`, `static_fallback`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// Stored payload kind (`schema`, `route`, `requeue`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_kind: Option<String>,
    /// Draft source kind of a schema payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<String>,
    /// Stable exclusion/parking reason, when the payload carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excluded_reason: Option<String>,
    /// Timestamp the fragment was verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<String>,
    /// Commit the fragment was verified at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_commit: Option<String>,
    /// Nasca version that verified the fragment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nasca_version: Option<String>,
    /// Verification state against the workspace pin (`fresh`, `stale`,
    /// `unknown`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<String>,
    /// Kept elements stored for this task.
    pub kept_elements: usize,
}

/// One probe run that exercised the element's route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedRun {
    /// `probe_runs` row id, when assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_run_id: Option<i64>,
    /// Base URL probed by the run.
    pub base_url: String,
    /// Run start timestamp.
    pub started_at: String,
    /// Run finish timestamp, when finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Probe step names whose method and path matched the element's route.
    pub steps: Vec<String>,
}

/// Explanation of one kept element's evidence grade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementExplanation {
    /// Owning task id.
    pub task_id: String,
    /// Canonical RFC 6901 pointer.
    pub pointer: String,
    /// Stable element-kind spelling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_kind: Option<String>,
    /// Evidence grade spelling (`static`, `cited`, `inferred`, `observed:n`).
    pub grade: String,
    /// Verified citation, quoted from stored evidence (never re-read source).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
    /// Declared dependencies beyond the citation (issue #103), quoted from
    /// stored evidence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<Dependency>,
    /// Dependency derivation status (`known`/`unknown`) when the record carries
    /// one; legacy records report unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_status: Option<String>,
    /// Which stage set the grade: `adapter`, `draft`, `probe`, `inferred`, or
    /// `unknown`.
    pub source_stage: String,
    /// Probe runs that observed this element (for `observed` grades).
    #[serde(default)]
    pub observed_runs: Vec<ObservedRun>,
    /// Fragment verification state (`fresh`, `stale`, `unknown`).
    pub verification: String,
}

/// Explanation of one rejected element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropExplanation {
    /// Owning task id.
    pub task_id: String,
    /// `drops` row id, when assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_id: Option<i64>,
    /// Canonical RFC 6901 pointer.
    pub pointer: String,
    /// Stable element-kind spelling.
    pub element_kind: String,
    /// Exact drop reason (`fileMissing`, `rangeInvalid`, `spanTooWide`,
    /// `snippetMismatch`, `anchorMismatch`).
    pub drop_reason: String,
    /// Rejected citation, when the element was cited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
    /// When the drop was recorded.
    pub created_at: String,
}

/// Explanation of one semantic finding or type mismatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingExplanation {
    /// Finding family: `semantic` or `type-mismatch`.
    pub source: String,
    /// Check kind or mismatch kind.
    pub kind: String,
    /// Owning task id, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Canonical RFC 6901 pointer of the affected element.
    pub pointer: String,
    /// Human-readable detail.
    pub detail: String,
    /// Semantic confidence (`error` or `review`) when a producer persisted it;
    /// stored requeue payloads do not carry it today, so it is usually omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
    /// What the source supports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// What the draft says instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
}

/// Requeue provenance for a target that was reopened for more work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequeueExplanation {
    /// Requeue task id (`requeue:<target_key>`).
    pub task_id: String,
    /// Lifecycle status of the requeue task.
    pub status: String,
    /// Stable reason code (`unexpectedStatus`, `typeMismatch`, hygiene code...).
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
    /// What the draft expected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// What the live response or hygiene check observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
    /// Live HTTP status for a probe mismatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    /// Vimanam hygiene finding code, when requeued by `nasca check`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hygiene_finding: Option<String>,
    /// Why a dependency went stale (`fileMissing`, `rangeInvalid`,
    /// `contentMismatch`) when the reason is `dependencyStale` (issue #103).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_reason: Option<String>,
    /// Requeue chain: this requeue, its canonical task, and every other
    /// requeue answering the same canonical task, in task order.
    #[serde(default)]
    pub chain: Vec<String>,
}

/// Structured answer to one [`ExplainQuery`].
///
/// Serialized verbatim by `nasca explain --json` and returned by the
/// `nasca_explain` MCP tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Explanation {
    /// Target exactly as queried (trimmed).
    pub target: String,
    /// Whether any stored row matched the target.
    pub resolved: bool,
    /// Owning task summary, when a task matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskSummary>,
    /// Kept elements matching the target, with grade provenance.
    #[serde(default)]
    pub evidence: Vec<ElementExplanation>,
    /// Rejected elements matching the target.
    #[serde(default)]
    pub drops: Vec<DropExplanation>,
    /// Semantic/type findings affecting the target.
    #[serde(default)]
    pub findings: Vec<FindingExplanation>,
    /// First matching completeness row (deterministic order), when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completeness: Option<CompletenessRow>,
    /// Requeue provenance, when the target was requeued.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requeue: Option<RequeueExplanation>,
    /// Resolution, staleness, and next-step notes.
    #[serde(default)]
    pub notes: Vec<String>,
}

impl Explanation {
    fn new(target: &str) -> Self {
        Self {
            target: target.to_owned(),
            resolved: false,
            task: None,
            evidence: Vec::new(),
            drops: Vec::new(),
            findings: Vec::new(),
            completeness: None,
            requeue: None,
            notes: Vec::new(),
        }
    }

    fn push_note(&mut self, note: impl Into<String>) {
        let note = note.into();
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }
}

/// Parsed verified fragment plus its stored evidence.
struct FragmentInfo {
    task_id: String,
    verified_commit: String,
    verified_at: String,
    nasca_version: String,
    verification: String,
    draft: Option<DraftFragment>,
    evidence: Option<FragmentEvidence>,
}

/// One stored kept-element record with its owning task.
struct KeptRow<'a> {
    task_id: &'a str,
    record: &'a KeptElementRecord,
    verification: &'a str,
}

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

/// Whether `pointer` equals `prefix` or lives beneath it.
fn pointer_matches(pointer: &str, prefix: &str) -> bool {
    if pointer == prefix {
        return true;
    }
    pointer
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Parse `METHOD /path` (method case-insensitive, path starting with `/`).
fn split_route_key(value: &str) -> Option<(Method, String)> {
    let (method, path) = value.split_once(' ')?;
    let method = Method::parse(method).ok()?;
    if !path.starts_with('/') {
        return None;
    }
    Some((method, path.to_owned()))
}

/// Stored route bases keyed by their unescaped `METHOD /path` route key, as
/// the workspace stores it and as the emitted contract spells it.
fn route_keys_and_bases(tasks: &[Task], infos: &[FragmentInfo]) -> BTreeMap<String, String> {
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
fn canonicalize_pointer(raw: &str, route_bases: &BTreeMap<String, String>) -> String {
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
fn schema_names(tasks: &[Task], infos: &[FragmentInfo]) -> BTreeSet<String> {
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
fn schema_name_like(target: &str, names: &BTreeSet<String>) -> bool {
    names.contains(target)
        || target
            .split_once('.')
            .is_some_and(|(name, _)| names.contains(name))
}

/// Resolve a schema spelling (`User` or `User.email.nested`) to its schema
/// name and candidate pointer prefixes.
fn resolve_schema_spec(spec: &str, names: &BTreeSet<String>) -> Option<(String, Vec<String>)> {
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
fn task_prefixes(task: &Task) -> Vec<String> {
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

/// Parse a task's stored payload as a requeue payload.
fn requeue_payload(task: &Task) -> Option<RequeuePayload> {
    let raw = task.payload_json.as_deref()?;
    match TaskPayload::from_json(raw).ok()? {
        TaskPayload::Requeue(payload) => Some(payload),
        _ => None,
    }
}

/// Build the requeue provenance section, including the requeue chain
/// (this requeue -> canonical task -> sibling requeues).
fn build_requeue_explanation(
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
fn finding_from_requeue(task: &Task, payload: &RequeuePayload) -> Option<FindingExplanation> {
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
fn finding_source(code: &str) -> &'static str {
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
fn requeue_pointer(payload: &RequeuePayload) -> String {
    if let Some((method, path)) = payload.target_key.split_once(' ') {
        route_pointer(&method.to_uppercase(), path)
    } else {
        schema_pointer(&payload.target_key)
    }
}

/// One-line detail for a stored requeue finding.
fn requeue_detail(payload: &RequeuePayload) -> String {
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
fn unique_task_for_pointer<'a>(tasks: &'a [Task], pointer: &str) -> Option<&'a Task> {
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
fn unique_completeness_subject(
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
fn task_summary(task: &Task, info: Option<&FragmentInfo>, pin: &str) -> TaskSummary {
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
fn route_identities_for_task(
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

/// Up to three nearest stored names for an unresolved target.
fn suggest_targets(target: &str, tasks: &[Task], infos: &[FragmentInfo]) -> Vec<String> {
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
fn edit_distance(left: &str, right: &str) -> usize {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_prefix_matching_respects_token_boundaries() {
        assert!(pointer_matches("/paths/GET ~1a", "/paths/GET ~1a"));
        assert!(pointer_matches(
            "/paths/GET ~1a/responses/200",
            "/paths/GET ~1a"
        ));
        assert!(!pointer_matches("/paths/GET ~1ab", "/paths/GET ~1a"));
        assert!(!pointer_matches(
            "/paths/GET ~1a",
            "/paths/GET ~1a/responses"
        ));
    }

    #[test]
    fn a_probe_run_is_found_by_the_path_of_its_steps() {
        let found = |template: &str, ambiguous: serde_json::Value, path: &str| {
            let step = serde_json::json!({
                "name": "one", "method": "GET", "path_template": template, "status": 200,
                "status_matched": true, "expected_status": [200], "unauthenticated_status": null,
                "saved_variables": [], "response_json_present": true,
                "response_content_type": null, "error": null,
            });
            let summary = serde_json::json!({
                "base_url": "http://127.0.0.1", "auth_configured": false, "steps": [step],
                "all_statuses_matched": true, "has_errors": false, "ambiguous_steps": ambiguous,
            });
            let run = ProbeRun {
                id: Some(1),
                base_url: String::new(),
                started_at: String::new(),
                finished_at: None,
                summary_json: Some(summary.to_string()),
            };
            !matching_probe_runs(&[run], &[("GET".to_owned(), path.to_owned())]).is_empty()
        };
        let none = serde_json::Value::Null;
        for path in ["/x/{id}", "/x/:id", "/x/{id:[0-9]+}"] {
            assert!(found("/x/{{v}}", none.clone(), path), "{path}");
            assert!(found("/x/{{v}}?a=/", none.clone(), path), "{path}");
            assert!(!found("/x/{{v}}/", none.clone(), path), "{path}");
            assert!(!found("/y/{{v}}", none.clone(), path), "{path}");
            assert!(
                !found("/x/{{v}}", serde_json::json!(["one"]), path),
                "{path}"
            );
        }
    }

    #[test]
    fn route_key_parsing_requires_method_and_absolute_path() {
        assert_eq!(
            split_route_key("get /api/runs"),
            Some((Method::Get, "/api/runs".to_owned()))
        );
        assert_eq!(
            split_route_key("POST /"),
            Some((Method::Post, "/".to_owned()))
        );
        assert_eq!(split_route_key("GET api/runs"), None);
        assert_eq!(split_route_key("FETCH /api/runs"), None);
        assert_eq!(split_route_key("/api/runs"), None);
    }

    #[test]
    fn verification_state_compares_verified_commit_to_pin() {
        assert_eq!(verification_state("abc", "abc"), VERIFICATION_FRESH);
        assert_eq!(verification_state("abc", "def"), VERIFICATION_STALE);
        assert_eq!(verification_state("", "def"), VERIFICATION_UNKNOWN);
        assert_eq!(verification_state("abc", ""), VERIFICATION_UNKNOWN);
    }

    #[test]
    fn source_stage_maps_every_grade() {
        assert_eq!(source_stage("static"), STAGE_ADAPTER);
        assert_eq!(source_stage("cited"), STAGE_DRAFT);
        assert_eq!(source_stage("observed:4"), STAGE_PROBE);
        assert_eq!(source_stage("inferred"), STAGE_INFERRED);
        assert_eq!(source_stage("mystery"), STAGE_UNKNOWN);
    }

    #[test]
    fn edit_distance_matches_known_values() {
        assert_eq!(edit_distance("runs", "runs"), 0);
        assert_eq!(edit_distance("runz", "runs"), 1);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("a", "b"), 1);
    }

    #[test]
    fn unique_task_for_pointer_attaches_only_unambiguous_non_requeue_tasks() {
        let single = Task::pending("schema:A", TaskKind::Schema, "A");
        let pointer = "/components/schemas/A/properties/field";
        assert_eq!(
            unique_task_for_pointer(std::slice::from_ref(&single), pointer)
                .map(|task| task.id.as_str()),
            Some("schema:A")
        );

        // Two tasks claiming the same prefix are ambiguous: no guess.
        let duplicate = Task::pending("schema:A-copy", TaskKind::Schema, "A");
        assert!(unique_task_for_pointer(&[single, duplicate], pointer).is_none());

        // Requeue rows are reported in the requeue section, not as owners.
        let requeue = Task::pending("requeue:A", TaskKind::Requeue, "A");
        assert!(unique_task_for_pointer(&[requeue], pointer).is_none());
    }

    #[test]
    fn finding_from_requeue_projects_stored_hygiene_payload() {
        let task = Task::pending("requeue:RunSummary", TaskKind::Requeue, "RunSummary");
        let mut payload = RequeuePayload::new("requeue:RunSummary", "RunSummary", "type-mismatch");
        payload.canonical_task_id = Some("schema:RunSummary".to_owned());
        payload.pointer = Some("/components/schemas/RunSummary/properties/seed".to_owned());
        payload.element_kind = Some("requestField".to_owned());
        payload.expected = Some("integer".to_owned());
        payload.observed = Some("string".to_owned());
        payload.hygiene_finding = Some("type-mismatch".to_owned());

        let finding = finding_from_requeue(&task, &payload).expect("finding");
        assert_eq!(finding.source, "type-mismatch");
        assert_eq!(finding.kind, "type-mismatch");
        assert_eq!(finding.task_id.as_deref(), Some("schema:RunSummary"));
        assert_eq!(
            finding.pointer,
            "/components/schemas/RunSummary/properties/seed"
        );
        assert!(finding.detail.contains("expected integer"));
        assert!(finding.detail.contains("observed string"));

        // A requeue without a persisted finding code is not a finding.
        let probe =
            RequeuePayload::new("requeue:GET /api/runs", "GET /api/runs", "unexpectedStatus");
        assert!(finding_from_requeue(&task, &probe).is_none());
    }
}
