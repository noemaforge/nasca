use crate::app::{FragmentEvidence, KeptElementRecord};
use crate::completeness::{CompletenessReport, CompletenessRow};
use crate::core::dependency::Dependency;
use crate::core::evidence::ElementKind;
use crate::core::fragment::{Citation, DraftFragment};
use crate::io::store::{DropRecord, Meta, ProbeRun, Task, VerifiedFragment};
use serde::{Deserialize, Serialize};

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
    pub(super) fn new(target: &str) -> Self {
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

    pub(super) fn push_note(&mut self, note: impl Into<String>) {
        let note = note.into();
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }
}

/// Parsed verified fragment plus its stored evidence.
pub(super) struct FragmentInfo {
    pub(super) task_id: String,
    pub(super) verified_commit: String,
    pub(super) verified_at: String,
    pub(super) nasca_version: String,
    pub(super) verification: String,
    pub(super) draft: Option<DraftFragment>,
    pub(super) evidence: Option<FragmentEvidence>,
}

/// One stored kept-element record with its owning task.
pub(super) struct KeptRow<'a> {
    pub(super) task_id: &'a str,
    pub(super) record: &'a KeptElementRecord,
    pub(super) verification: &'a str,
}
