use super::task_builders::ClaimPayload;
use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::adapters::SchemaSelection;
use crate::completeness::CompletenessReport;
use crate::core::discovery::{DiscoverySource, Method, Transport};
use crate::core::fragment::Citation;
use crate::io::store::TaskStatus;
use crate::io::vimanam::HygieneFinding;
use crate::semantic_checks::SemanticFindingReport;
use crate::type_mismatch::TypeMismatchReport;

/// Summary returned by [`App::discover`].
///
/// Counts describe the discovery run (idempotent re-runs report the same
/// counts even though existing task rows are updated in place).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverSummary {
    /// Adapter ids that detected the repository and ran discovery, in
    /// registration order.
    pub adapters_used: Vec<String>,
    /// Phase 1.5 schema tasks kept reachable and enqueued/upserted as
    /// pending or existing work. With `--schemas all` this equals
    /// `schemas_discovered`; reachable-only runs omit parked schemas here
    /// (see `schemas_parked`).
    pub schemas_enqueued: usize,
    /// Total Phase 1.5 schemas discovered by adapters, including parked
    /// unreachable schemas (issue #90; `#[serde(default)]` for older JSON).
    #[serde(default)]
    pub schemas_discovered: usize,
    /// Discovered schemas in the reachable closure (equals
    /// `schemas_discovered` in `all` mode or after an unknown-seed
    /// fail-open).
    #[serde(default)]
    pub schemas_reachable: usize,
    /// Discovered schemas parked as `excluded` with reason
    /// `unreachable_schema`.
    #[serde(default)]
    pub schemas_parked: usize,
    /// Schema selection mode used (`reachable` or `all`).
    #[serde(default)]
    pub schema_selection: SchemaSelection,
    /// True when reachable mode found unknown handler seeds and failed open
    /// to keeping every discovered schema.
    #[serde(default)]
    pub schema_fallback_all: bool,
    /// Route task ids whose handler schema seeds could not be determined
    /// (inline/unknown handlers, opaque returns, unannotated Python views).
    #[serde(default)]
    pub unknown_seed_routes: Vec<String>,
    /// Phase 2 route tasks discovered (and enqueued/upserted).
    pub routes_enqueued: usize,
    /// Total adapter-reported exclusions (route exclusions plus skipped
    /// test-code sources). Equals the sum of `exclusions_by_reason` values;
    /// only non-test-code exclusions become `excluded` task rows.
    pub exclusions: usize,
    /// All adapter-reported exclusions (route exclusions plus skipped
    /// test-code sources) counted by machine-readable reason.
    #[serde(default)]
    pub exclusions_by_reason: BTreeMap<String, usize>,
    /// OpenAPI `info.title` seed declared by the discovered framework app
    /// (for example `FastAPI(title="...")`), when statically known. Persisted
    /// into workspace metadata only when it has no non-blank title yet; an
    /// explicit `assemble --title` still wins.
    #[serde(default)]
    pub title: Option<String>,
    /// OpenAPI `info.version` seed declared by the discovered framework app,
    /// when statically known (same precedence as [`Self::title`]).
    #[serde(default)]
    pub version: Option<String>,
    /// Total number of task rows in the workspace after discovery.
    pub tasks_total: usize,
}

/// Pending task counts by kind after a [`App::next`] claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TaskCounts {
    /// Pending schema tasks.
    pub schema: usize,
    /// Pending route tasks.
    pub route: usize,
    /// Pending requeue tasks.
    pub requeue: usize,
    /// Sum of all pending task kinds.
    pub total: usize,
}

/// Result of [`App::next`]: a leased batch of claim payloads plus remaining
/// pending counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextBatch {
    /// Lease/claim id shared by all tasks in this batch.
    pub claim_id: String,
    /// Lease expiry shared by the claimed tasks (`claimed_at + lease_ttl_secs`,
    /// fixed-width ISO-8601 UTC), absent when no task was claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<String>,
    /// Claimed task payloads.
    pub tasks: Vec<ClaimPayload>,
    /// Pending task counts remaining after this claim.
    pub remaining_counts: TaskCounts,
}

/// Structured input for [`App::register_route`].
///
/// Mirrors the CLI flags for `nasca register-route`: a raw HTTP method and
/// route path, an optional transport (defaults to HTTP), the required
/// operation citation, and an optional handler citation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterRouteInput {
    /// HTTP method spelling (case-insensitive, canonicalized by `App`).
    pub method: String,
    /// Raw route path; must start with `/` and contain no whitespace/control
    /// characters.
    pub path: String,
    /// How the route is served; `None` defaults to [`Transport::Http`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<Transport>,
    /// Citation of the route registration / router declaration (operation
    /// anchor).
    pub operation_citation: Citation,
    /// Optional handler declaration citation (rules 1–4 only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler_citation: Option<Citation>,
}

impl RegisterRouteInput {
    /// Construct an input with default HTTP transport and no handler citation.
    #[must_use]
    pub fn new(
        method: impl Into<String>,
        path: impl Into<String>,
        operation_citation: Citation,
    ) -> Self {
        Self {
            method: method.into(),
            path: path.into(),
            transport: None,
            operation_citation,
            handler_citation: None,
        }
    }

    /// Set the route transport (an omitted transport defaults to HTTP).
    #[must_use]
    pub fn with_transport(mut self, transport: Transport) -> Self {
        self.transport = Some(transport);
        self
    }

    /// Attach an optional handler citation.
    #[must_use]
    pub fn with_handler_citation(mut self, citation: Citation) -> Self {
        self.handler_citation = Some(citation);
        self
    }
}

/// Structured result of [`App::register_route`].
///
/// On success the task row has already been enqueued as a pending `route`
/// task with `discovery_source = agent_registered` and a complete
/// [`RouteTaskPayload`]. On failure nothing is enqueued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterRouteResult {
    /// Canonical task id (`route:METHOD /path`).
    pub task_id: String,
    /// Canonical uppercase HTTP method.
    pub method: Method,
    /// Validated raw route path from the request.
    pub path: String,
    /// Route transport (`http` when omitted in the input).
    pub transport: Transport,
    /// Verified operation citation.
    pub operation_citation: Citation,
    /// Verified handler citation, when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler_citation: Option<Citation>,
    /// Route discovery source (always `agent_registered`).
    pub discovery_source: DiscoverySource,
    /// Enqueued task status (always `pending` on success).
    pub status: TaskStatus,
}

/// An exact integer ratio with a rounded basis-point representation.
///
/// `basis_points` is `round(numerator * 10_000 / denominator)` using integer
/// arithmetic (half up), or `0` when `denominator == 0`. Serializing an
/// integer rate avoids floating-point `NaN`/`infinity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rate {
    /// Ratio numerator.
    pub numerator: usize,
    /// Ratio denominator.
    pub denominator: usize,
    /// Rounded basis points (`0..=10_000` for ratios <= 1), or `0` when the
    /// denominator is zero.
    pub basis_points: u32,
}

impl Rate {
    /// Build a rate from numerator and denominator counts.
    #[must_use]
    pub fn from_counts(numerator: usize, denominator: usize) -> Self {
        let basis_points = if denominator == 0 {
            0
        } else {
            let numerator = u128::try_from(numerator).unwrap_or(u128::MAX);
            let denominator = u128::try_from(denominator).unwrap_or(u128::MAX);
            let rounded = (numerator
                .saturating_mul(10_000)
                .saturating_add(denominator / 2))
                / denominator;
            u32::try_from(rounded.min(u128::from(u32::MAX))).unwrap_or(u32::MAX)
        };
        Self {
            numerator,
            denominator,
            basis_points,
        }
    }
}

/// Route coverage section of [`Report`].
///
/// Counts `route` tasks by lifecycle status plus deterministic adapter
/// exclusions, which discovery records as `kind = requeue`, `status =
/// excluded`, id `exclude:<METHOD> <path>`. `total` is the sum of `done`,
/// `pending`, `claimed`, and `excluded`. Exclusion rows are counted once per
/// canonical `(Method, path)` route (issue #161): an exclusion row whose
/// canonical key is already accounted by a route task row, or by an earlier
/// exclusion row, does not add to `total` and is reported as `unaccounted`
/// instead, so `total + unaccounted` equals the number of stored
/// route-operation rows (route tasks plus non-test-code adapter exclusion
/// rows). Route task rows themselves are counted as stored: a re-discovery
/// that respells a path placeholder can leave two route rows for one
/// canonical operation, and both count (their ids use the raw spelling).
/// Operations the
/// adapter collapsed before recording any row (multiple dynamic views behind
/// one exclusion entry, or views it never recognized) are invisible to the
/// report layer and never appear in either count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteCoverage {
    /// Total route work items (`done + pending + claimed + excluded`).
    pub total: usize,
    /// Route tasks completed by a verified submission.
    pub done: usize,
    /// Route tasks waiting to be claimed.
    pub pending: usize,
    /// Route tasks currently leased to a claim.
    pub claimed: usize,
    /// Excluded route rows (adapter exclusions plus any excluded route task).
    pub excluded: usize,
    /// Exclusion rows that do not add a distinct canonical route (their
    /// `(Method, path)` key is already counted by a route task or an earlier
    /// exclusion row), so the operations they stand for cannot be attributed
    /// to a distinct route in `total`.
    #[serde(default)]
    pub unaccounted: usize,
    /// Exclusion reason breakdown from stored requeue payloads (`unknown`
    /// when an excluded row has no parseable payload). Only rows counted
    /// under `excluded` contribute.
    pub excluded_reasons: BTreeMap<String, usize>,
}

/// Drop-rate section of [`Report`].
///
/// `kept` is the sum of `verified_fragments.kept_element_count`; `dropped` is
/// the append-only `drops` row count; `proposed = kept + dropped`. `rate` is
/// `dropped / proposed` as a [`Rate`] (basis points).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropRate {
    /// Total dropped elements in the `drops` table.
    pub dropped: usize,
    /// Total kept elements across verified fragments.
    pub kept: usize,
    /// Total proposed elements (`kept + dropped`).
    pub proposed: usize,
    /// Drop rate (`dropped / proposed`) in basis points.
    pub rate: Rate,
    /// Drop counts keyed by `drops.element_kind` (deterministic order).
    pub by_element_kind: BTreeMap<String, usize>,
    /// Drop counts keyed by `drops.drop_reason` (deterministic order).
    pub by_drop_reason: BTreeMap<String, usize>,
}

/// Evidence-grade mix across kept elements in all verified fragments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceMix {
    /// Total kept elements counted from `evidence_json` records.
    pub total: usize,
    /// Kept elements with `static` evidence.
    #[serde(rename = "static")]
    pub static_count: usize,
    /// Kept elements with `cited` evidence.
    pub cited: usize,
    /// Kept elements with `inferred` evidence.
    pub inferred: usize,
    /// Kept elements with `observed` evidence (any probe count).
    pub observed: usize,
}

/// Dependency-evidence section of [`Report`] (issue #103).
///
/// Counts kept elements by whether their dependency set is known or unknown
/// (the issue #102 distinction: an empty known set is "none", an unknown one
/// means metadata was incomplete) and declared dependencies by kind.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DependencyStats {
    /// Kept elements examined across verified fragments. Equals
    /// `with_dependencies + without_dependencies + unknown`.
    pub elements: usize,
    /// Elements carrying at least one declared dependency (whatever their
    /// derivation status; see `partial`).
    pub with_dependencies: usize,
    /// Elements whose metadata was complete and that declare no dependency.
    pub without_dependencies: usize,
    /// Elements with no recorded dependency whose set is unknown: metadata
    /// was missing or incomplete, or the record predates dependency tracking.
    /// An empty set here is not proof of none.
    pub unknown: usize,
    /// Elements with recorded dependencies but an unknown (possibly
    /// incomplete) derivation status. A subset of `with_dependencies`, so the
    /// three top-level buckets above stay a partition.
    pub partial: usize,
    /// Total declared dependencies.
    pub total: usize,
    /// Declared dependencies by kind (`type_definition`, `helper`, ...).
    pub by_kind: BTreeMap<String, usize>,
}

/// Hygiene and requeue-task section of [`Report`].
///
/// Counts `requeue` task rows by status, reason, and vimanam hygiene
/// finding code, excluding adapter route exclusions (stored as
/// `kind = requeue`, `status = excluded`, id `exclude:*`), which are
/// counted only under route coverage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HygieneStats {
    /// Total `requeue` task rows.
    pub requeue_tasks: usize,
    /// Pending requeue tasks.
    pub pending: usize,
    /// Currently claimed requeue tasks.
    pub claimed: usize,
    /// Completed requeue tasks.
    pub done: usize,
    /// Excluded requeue rows (excluding adapter route exclusions).
    pub excluded: usize,
    /// Requeue reason breakdown from stored payloads.
    pub by_reason: BTreeMap<String, usize>,
    /// Number of requeue payloads carrying a `hygiene_finding` code.
    pub hygiene_findings: usize,
    /// Counts keyed by stored `hygiene_finding` code.
    pub by_hygiene_finding: BTreeMap<String, usize>,
}

/// One probe-run entry in [`ProbeStats`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeRunReport {
    /// Store row id, when assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    /// Base URL that was probed.
    pub base_url: String,
    /// Run start timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub started_at: String,
    /// Run finish timestamp, when finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Parsed `summary_json`, when present (malformed JSON is preserved as a
    /// JSON string).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<serde_json::Value>,
}

/// Live-probe section of [`Report`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeStats {
    /// Total `probe_runs` rows.
    pub runs: usize,
    /// Probe runs with a `finished_at` timestamp.
    pub finished: usize,
    /// Probe runs without a `finished_at` timestamp.
    pub unfinished: usize,
    /// Probe-run entries in store id order.
    pub entries: Vec<ProbeRunReport>,
}

/// Schema coverage section of [`Report`] (issue #90).
///
/// `total` counts every `schema` task row (`done + pending + claimed +
/// excluded`). `parked` counts `excluded` schema rows with reason
/// `unreachable_schema`; `reachable` is `total - parked` (the schemas kept in
/// the active/reachable set, including already submitted ones).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SchemaCoverage {
    /// Total schema task rows (`done + pending + claimed + excluded`).
    pub total: usize,
    /// Schema tasks completed by a verified submission.
    pub done: usize,
    /// Schema tasks waiting to be claimed.
    pub pending: usize,
    /// Schema tasks currently leased to a claim.
    pub claimed: usize,
    /// Excluded schema rows (parked unreachable schemas).
    pub excluded: usize,
    /// Schema tasks not parked (`total - parked`).
    #[serde(default)]
    pub reachable: usize,
    /// Excluded schema rows parked with reason `unreachable_schema`.
    #[serde(default)]
    pub parked: usize,
    /// Exclusion reason breakdown from stored schema payloads (`unknown`
    /// when an excluded row has no parseable reason).
    #[serde(default)]
    pub excluded_reasons: BTreeMap<String, usize>,
}

/// Serializable scorecard returned by [`App::report`] and `nasca report`:
/// task coverage, drop rate, evidence mix, hygiene, type/semantic findings,
/// contract completeness, and probe runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// Schema coverage by status and parking reason.
    #[serde(default)]
    pub schema_coverage: SchemaCoverage,
    /// Route coverage by status and exclusion reason.
    pub route_coverage: RouteCoverage,
    /// Drop counts, rate, and breakdowns.
    pub drop_rate: DropRate,
    /// Evidence-grade mix across kept elements.
    pub evidence_mix: EvidenceMix,
    /// Declared dependency evidence beyond cited spans (issue #103).
    #[serde(default)]
    pub dependencies: DependencyStats,
    /// Hygiene/requeue task statistics.
    pub hygiene: HygieneStats,
    /// Read-only type-mismatch count derived from stored verified schema
    /// fragments against their canonical task property metadata.
    #[serde(default)]
    pub type_mismatches: TypeMismatchReport,
    /// Read-only semantic consistency findings (issue #101) derived from
    /// stored verified schema and route fragments.
    #[serde(default)]
    pub semantic_findings: SemanticFindingReport,
    /// Contract completeness (issue #102): per-element/capability rows
    /// classified known / absent / unknown / not_applicable, derived from
    /// stored state only.
    #[serde(default)]
    pub completeness: CompletenessReport,
    /// Probe-run statistics and summaries.
    pub probes: ProbeStats,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
pub(super) const fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// Result status of [`App::check`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CheckStatus {
    /// `vimanam surface` ran and its Contract v2 surface was ingested.
    Ready,
    /// `vimanam` is missing, too old, or lacks the `surface` subcommand; the
    /// check degraded cleanly with no requeues.
    Degraded {
        /// Clear warning explaining why the hygiene check was skipped.
        reason: String,
    },
}

/// Structured result of [`App::check`] / `nasca check` / `nasca_check`.
///
/// `findings` are sorted and deduplicated by `(kind, task_id, pointer)`;
/// `requeues_enqueued` counts one `requeue:<target_key>` row per distinct
/// canonical route/schema task affected (including reopened terminal rows).
/// On a degraded status, `findings` is empty, `requeues_enqueued` is zero,
/// and `version` is `Some(..)` only when a version string was obtained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    /// Readiness or clean-degradation status.
    pub status: CheckStatus,
    /// Parsed `vimanam` version, when known.
    pub version: Option<String>,
    /// Sorted, deduplicated hygiene findings.
    pub findings: Vec<HygieneFinding>,
    /// Requeue task rows written or reopened (one per affected canonical task).
    pub requeues_enqueued: usize,
    /// Resolved path of the assembled OpenAPI spec that was checked.
    pub spec_path: PathBuf,
    /// SHA-256 of the spec reported by `vimanam surface` (`None` when degraded).
    pub file_sha256: Option<String>,
}
