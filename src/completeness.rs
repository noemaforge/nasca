//! Contract completeness report, separate from task completion (issue #102).
//!
//! `nasca report` already shows task completion ("7/7 routes done"), but a
//! route counts as done once it has an operation and one status code, even
//! with no parameters, request body or response shape. This module classifies
//! the stored contract elements into four honest states:
//!
//! - [`CompletenessStatus::Known`] - evidence exists (a verified operation,
//!   schema, response, parameter, security requirement, probe step, ...), or
//!   an explicit no-auth statement was read from source
//!   (`requires_auth = false`; the fragment has no no-auth element to cite).
//! - [`CompletenessStatus::Absent`] - we looked and the element is genuinely
//!   not there (a schema parked as unreachable, or no route referencing a
//!   schema once every route is terminal and no route exclusion is
//!   unresolved).
//! - [`CompletenessStatus::Unknown`] - it cannot be determined from stored
//!   state (a pending/claimed task, an unresolved route exclusion such as a
//!   `dynamic_url` or unresolved mount, a dropped element or inline child,
//!   unrecorded handler seeds, no probe run or a failed probe step, missing
//!   field metadata).
//! - [`CompletenessStatus::NotApplicable`] - the capability cannot apply
//!   (`GET`/`HEAD` has no request body, a `204`/`304`/`1xx` response has no
//!   content, a non-HTTP transport has no HTTP probe step, an unsupported
//!   framework has no adapter).
//!
//! `Absent` and `Unknown` are never conflated. Denominators exclude `Absent`
//! and `NotApplicable`, so a correct `204 No Content` is never counted as
//! missing: `denominator = known + unknown` and
//! `documented_basis_points = known / denominator`.
//!
//! Everything is derived from stored state only (`tasks` statuses and
//! payloads, `verified_fragments` drafts and evidence, `probe_runs` summaries,
//! and the `meta` adapter list); discovery and adapters are never re-run.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use crate::adapters::{REASON_UNREACHABLE_SCHEMA, route_key};
use crate::app::{FragmentEvidence, RouteTaskPayload, SchemaTaskPayload, TaskPayload};
use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::{
    DraftFragment, ParameterLocation, PropertyDraft, RouteFragment, SchemaFragment,
};
use crate::core::gap_summary::{Status, Tally, rebase, summarize};
use crate::core::path_template::normalize_path_template;
use crate::io::pointer::{
    STATIC_FALLBACK_PATH, append_token, emitted_path, flatten_constraints, flatten_schema_fragment,
    route_fragment_pointer, route_pointer, schema_pointer, static_fallback_pointer,
};
use crate::io::store::{Meta, ProbeRun, Task, TaskKind, TaskStatus, VerifiedFragment};

/// Capability row: the operation itself (discovered, assembled or excluded).
pub const CAPABILITY_OPERATION: &str = "operation";
/// Capability row: security requirement or explicit no-auth statement.
pub const CAPABILITY_SECURITY: &str = "security";
/// Capability row: request body documented.
pub const CAPABILITY_REQUEST_BODY: &str = "request_body";
/// Capability row: every path parameter documented as `in: path`.
pub const CAPABILITY_PATH_PARAMETERS: &str = "path_parameters";
/// Capability row: response body schemas documented.
pub const CAPABILITY_RESPONSE_SCHEMA: &str = "response_schema";
/// Capability row: handler schema seeds known.
pub const CAPABILITY_HANDLER_SCHEMA: &str = "handler_schema";
/// Capability row: operation exercised by a live probe run.
pub const CAPABILITY_LIVE_VERIFICATION: &str = "live_verification";
/// Capability row: component schema declaration documented.
pub const CAPABILITY_SCHEMA: &str = "schema";
/// Capability row: schema fields documented with metadata.
pub const CAPABILITY_FIELDS: &str = "fields";
/// Capability row: schema referenced by at least one route.
pub const CAPABILITY_REFERENCED_BY_ROUTES: &str = "referenced_by_routes";
/// Capability row: framework adapter applicability for this workspace.
pub const CAPABILITY_ADAPTER: &str = "adapter";

/// Subject used for workspace-level rows.
pub const WORKSPACE_SUBJECT: &str = "workspace";

/// Completeness status of one contract element.
///
/// `documented` is accepted as a deserialization alias of [`Self::Known`]
/// (the spelling used by the issue).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletenessStatus {
    /// Evidence exists for the element.
    #[serde(alias = "documented")]
    Known,
    /// Positively established that the element is not there.
    Absent,
    /// Cannot be determined from stored state.
    Unknown,
    /// The capability cannot apply.
    NotApplicable,
}

impl CompletenessStatus {
    /// Stable JSON spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Known => "known",
            Self::Absent => "absent",
            Self::Unknown => "unknown",
            Self::NotApplicable => "not_applicable",
        }
    }
}

impl std::fmt::Display for CompletenessStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One classified contract element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletenessRow {
    /// Owning task id (`route:...`, `schema:...`, `exclude:...`) or
    /// [`WORKSPACE_SUBJECT`].
    pub subject: String,
    /// Capability name (see the `CAPABILITY_*` constants).
    pub capability: String,
    /// Honest classification of the element.
    pub status: CompletenessStatus,
    /// Stable reason/detail, omitted for ordinary documented rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// RFC 6901 pointer of the element, when the location is known: the one
    /// that `openapi.yaml` and `evidence.json` use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// The pointer that the workspace stores, when it is another one
    /// (`/paths/GET ~1items~1:id` for the emitted `/paths/GET ~1items~1{id}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_pointer: Option<String>,
}

impl CompletenessRow {
    /// The pointer to look up in stored fragments, evidence and drops.
    #[must_use]
    pub fn workspace_pointer(&self) -> Option<&str> {
        self.stored_pointer.as_deref().or(self.pointer.as_deref())
    }
}

/// Per-capability (or overall) completeness counts.
///
/// `denominator = known + unknown`; `absent` and `not_applicable` are
/// excluded. `documented_basis_points` is `known / denominator` rounded
/// half-up, or `0` when the denominator is zero. `by_grade` counts `known`
/// rows by their evidence grade (`static`, `cited`, `inferred`, `observed`,
/// `unspecified`), and `by_reason` counts `absent`/`unknown` rows by reason.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompletenessTally {
    /// Rows with evidence.
    #[serde(default)]
    pub known: usize,
    /// Rows positively established as not there.
    #[serde(default)]
    pub absent: usize,
    /// Rows that cannot be determined.
    #[serde(default)]
    pub unknown: usize,
    /// Rows whose capability cannot apply.
    #[serde(default)]
    pub not_applicable: usize,
    /// `known + unknown` (the documented/missing denominator).
    #[serde(default)]
    pub denominator: usize,
    /// `known / denominator` in basis points, rounded half-up.
    #[serde(default)]
    pub documented_basis_points: u32,
    /// Known rows counted by evidence grade.
    #[serde(default)]
    pub by_grade: BTreeMap<String, usize>,
    /// Absent/unknown rows counted by reason.
    #[serde(default)]
    pub by_reason: BTreeMap<String, usize>,
}

impl CompletenessTally {
    fn record(&mut self, status: CompletenessStatus, grade: Option<&str>, reason: Option<&str>) {
        match status {
            CompletenessStatus::Known => {
                self.known += 1;
                let grade = grade.map_or("unspecified", normalize_grade).to_owned();
                *self.by_grade.entry(grade).or_default() += 1;
            }
            CompletenessStatus::Absent => self.absent += 1,
            CompletenessStatus::Unknown => self.unknown += 1,
            CompletenessStatus::NotApplicable => self.not_applicable += 1,
        }
        if matches!(
            status,
            CompletenessStatus::Absent | CompletenessStatus::Unknown
        ) && let Some(reason) = reason
        {
            *self.by_reason.entry(reason.to_owned()).or_default() += 1;
        }
    }

    fn finish(&mut self) {
        self.denominator = self.known + self.unknown;
        // One rounding rule for every rate in the workspace report.
        self.documented_basis_points =
            crate::app::Rate::from_counts(self.known, self.denominator).basis_points;
    }
}

/// Status histogram with all four statuses present at zero.
fn status_counts() -> BTreeMap<String, usize> {
    BTreeMap::from([
        ("absent".to_owned(), 0usize),
        ("known".to_owned(), 0),
        ("not_applicable".to_owned(), 0),
        ("unknown".to_owned(), 0),
    ])
}

/// Completeness section of [`crate::app::Report`] (issue #102).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletenessReport {
    /// Every classified element, sorted by `(subject, capability)`.
    #[serde(default)]
    pub rows: Vec<CompletenessRow>,
    /// Row counts keyed by status spelling (all four keys are always
    /// present).
    #[serde(default = "status_counts")]
    pub by_status: BTreeMap<String, usize>,
    /// Counts per capability, sorted by capability name.
    #[serde(default)]
    pub by_capability: BTreeMap<String, CompletenessTally>,
    /// Overall counts (equal to the sum of `by_capability`).
    #[serde(default)]
    pub totals: CompletenessTally,
}

impl Default for CompletenessReport {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            by_status: status_counts(),
            by_capability: BTreeMap::new(),
            totals: CompletenessTally::default(),
        }
    }
}

/// Known and unknown elements of one part of a [`CompletenessSummary`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompletenessCount {
    /// Elements with evidence.
    pub known: usize,
    /// Elements that cannot be determined.
    pub unknown: usize,
    /// `known + unknown`.
    pub denominator: usize,
    /// `known / denominator` in basis points, rounded half-up.
    pub documented_basis_points: u32,
}

impl From<Tally> for CompletenessCount {
    fn from(tally: Tally) -> Self {
        let denominator = tally.known + tally.unknown;
        Self {
            known: tally.known,
            unknown: tally.unknown,
            denominator,
            documented_basis_points: crate::app::Rate::from_counts(tally.known, denominator)
                .basis_points,
        }
    }
}

/// A capability with unknown elements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletenessGap {
    /// Capability name (see the `CAPABILITY_*` constants).
    pub capability: String,
    /// Number of elements that cannot be determined.
    pub unknown: usize,
}

/// The short form of a [`CompletenessReport`], for `assemble` and `verify`
/// (issue #163). `documented` and `live_verification` add up to
/// [`CompletenessReport::totals`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompletenessSummary {
    /// Everything that the source can show.
    pub documented: CompletenessCount,
    /// Operations that a live probe has confirmed, counted apart: before the
    /// first probe run they are all unknown, however complete the contract is.
    pub live_verification: CompletenessCount,
    /// The capabilities behind `documented.unknown`, most unknowns first.
    pub gaps: Vec<CompletenessGap>,
}

impl CompletenessReport {
    /// The short form of this report.
    #[must_use]
    pub fn summary(&self) -> CompletenessSummary {
        let rows = self.rows.iter().map(|row| {
            let status = match row.status {
                CompletenessStatus::Known => Status::Known,
                CompletenessStatus::Absent => Status::Absent,
                CompletenessStatus::Unknown => Status::Unknown,
                CompletenessStatus::NotApplicable => Status::NotApplicable,
            };
            (row.capability.as_str(), status)
        });
        let summary = summarize(rows, &CAPABILITY_LIVE_VERIFICATION);
        CompletenessSummary {
            documented: summary.documented.into(),
            live_verification: summary.probed.into(),
            gaps: summary
                .gaps
                .into_iter()
                .map(|(capability, unknown)| CompletenessGap {
                    capability: capability.to_owned(),
                    unknown,
                })
                .collect(),
        }
    }
}

/// Derive the completeness section from stored workspace state.
///
/// Reads only task lifecycle state and payloads, verified fragment drafts and
/// their kept-element evidence, probe run summaries, and the pinned adapter
/// list. Malformed stored payloads or fragments are classified `unknown`
/// with a reason rather than aborting the report.
#[must_use]
pub fn derive_completeness(
    tasks: &[Task],
    fragments: &[VerifiedFragment],
    probe_runs: &[ProbeRun],
    meta: Option<&Meta>,
) -> CompletenessReport {
    let stored = parse_stored_fragments(fragments);
    let payloads = parse_task_payloads(tasks);
    let probes = ProbeIndex::from_runs(probe_runs);
    let referenced = referenced_schema_names(&stored, &payloads);
    let route_ids = route_identities(tasks);
    let reachability = route_reachability(tasks, &stored, &payloads, &route_ids);

    let mut rows = RowSet::default();
    let mut seen_exclusions: HashSet<RouteKey> = HashSet::new();
    for task in tasks {
        match task.kind {
            TaskKind::Route => classify_route(
                task,
                payloads.get(task.id.as_str()),
                stored.get(&task.id),
                &probes,
                &mut rows,
            ),
            TaskKind::Schema => classify_schema(
                task,
                payloads.get(task.id.as_str()),
                stored.get(&task.id),
                &referenced,
                reachability,
                &mut rows,
            ),
            TaskKind::Requeue => classify_exclusion(
                task,
                payloads.get(task.id.as_str()),
                &route_ids,
                &mut seen_exclusions,
                &mut rows,
            ),
        }
    }
    if !tasks.is_empty() {
        classify_adapter(meta, &mut rows);
    }
    rows.finish()
}

/// Canonical `(Method, path)` identity of a route task or adapter exclusion row.
///
/// Both rows store `"<METHOD> <path>"` in `target_key`. Placeholder spellings
/// of the same template (`/api/runs/{id}`, `/api/runs/:id`,
/// `/api/runs/{run_id}`) share one canonical [`RouteKey`], matching the route
/// merge and the report's route coverage (issue #161).
#[must_use]
pub fn task_route_key(task: &Task) -> Option<RouteKey> {
    let (method, path) = task.target_key.split_once(' ')?;
    let method = Method::parse(method).ok()?;
    Some(route_key(method, path))
}

/// Route identities that already have a route task row.
fn route_identities(tasks: &[Task]) -> HashSet<RouteKey> {
    tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Route)
        .filter_map(task_route_key)
        .collect()
}

/// Whether an adapter exclusion leaves open the possibility of undiscovered
/// API operations, so schema reachability cannot be concluded.
///
/// Only positively non-API exclusions are non-blocking; every other reason
/// (dynamic URLs, unresolved/cyclic mounts, method-router variables, span
/// caps, unsupported templates, invalid or missing paths, ...) means the
/// adapter could not see the route and must block a conclusion.
fn exclusion_blocks_reachability(reason: &str) -> bool {
    match reason {
        // Skipped test sources are not API surface (not stored as task rows
        // today, but handled explicitly if they ever are).
        "test_code" => false,
        // rust-axum `.route_service(...)`: a served file/asset, not an API
        // operation, so it cannot reference component schemas.
        "route_service" => false,
        _ => true,
    }
}

/// Whether schema reachability can be concluded from stored route state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteReachability {
    /// Every route is accounted for: no pending route work, every done route
    /// has a readable fragment, and no exclusion is unresolved.
    Complete,
    /// Route tasks are still pending or claimed.
    Pending,
    /// A done route task has no readable stored route fragment, so the
    /// schemas it might reference cannot be known.
    UnreadableFragment,
    /// An exclusion could not be resolved (dynamic URL, unresolved mount,
    /// span cap, ...).
    UnresolvedExclusion,
}

impl RouteReachability {
    fn is_complete(self) -> bool {
        matches!(self, Self::Complete)
    }

    /// Why reachability cannot be concluded (`""` when complete).
    fn block_reason(self) -> &'static str {
        match self {
            Self::Complete => "",
            Self::Pending => "route tasks still pending",
            Self::UnreadableFragment => "route task done without a readable fragment",
            Self::UnresolvedExclusion => "unresolved route exclusion",
        }
    }
}

fn route_reachability(
    tasks: &[Task],
    stored: &BTreeMap<String, StoredFragment>,
    payloads: &BTreeMap<&str, TaskPayload>,
    route_ids: &HashSet<RouteKey>,
) -> RouteReachability {
    let routes: Vec<&Task> = tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Route)
        .collect();
    if routes
        .iter()
        .any(|task| !matches!(task.status, TaskStatus::Done | TaskStatus::Excluded))
    {
        return RouteReachability::Pending;
    }
    // A done route without a parsed route fragment might reference any
    // schema, so its absence from the reference set proves nothing.
    if routes.iter().any(|task| {
        task.status == TaskStatus::Done
            && !matches!(stored.get(&task.id), Some(StoredFragment::Route { .. }))
    }) {
        return RouteReachability::UnreadableFragment;
    }
    let unresolved = tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Requeue && task.id.starts_with("exclude:"))
        .any(|task| {
            let reason = requeue_reason(payloads.get(task.id.as_str())).unwrap_or("unknown");
            // An exclusion for a route that also has a route task is already
            // covered by that task; otherwise only positively non-API
            // exclusions are non-blocking.
            !(task_route_key(task).is_some_and(|id| route_ids.contains(&id))
                || !exclusion_blocks_reachability(reason))
        });
    if unresolved {
        RouteReachability::UnresolvedExclusion
    } else {
        RouteReachability::Complete
    }
}

/// One stored verified fragment parsed for completeness.
#[allow(
    clippy::large_enum_variant,
    reason = "a schema draft of 250 bytes is small, and few exist at a time"
)]
enum StoredFragment {
    Route {
        fragment: Box<RouteFragment>,
        kept: BTreeMap<String, String>,
    },
    Schema {
        fragment: SchemaFragment,
        kept: BTreeMap<String, String>,
    },
    Unreadable(String),
}

fn parse_stored_fragments(fragments: &[VerifiedFragment]) -> BTreeMap<String, StoredFragment> {
    let mut out = BTreeMap::new();
    for row in fragments {
        let parsed = (|| {
            let fragment: DraftFragment = serde_json::from_str(&row.fragment_json)
                .map_err(|err| format!("fragment_json: {err}"))?;
            let evidence: FragmentEvidence = serde_json::from_str(&row.evidence_json)
                .map_err(|err| format!("evidence_json: {err}"))?;
            let kept = evidence
                .kept
                .into_iter()
                .map(|record| (record.pointer, record.evidence))
                .collect();
            Ok(match fragment {
                DraftFragment::Route(route) => StoredFragment::Route {
                    fragment: route,
                    kept,
                },
                DraftFragment::Schema(schema) => StoredFragment::Schema {
                    fragment: schema,
                    kept,
                },
            })
        })();
        out.insert(
            row.task_id.clone(),
            parsed.unwrap_or_else(StoredFragment::Unreadable),
        );
    }
    out
}

fn parse_task_payloads(tasks: &[Task]) -> BTreeMap<&str, TaskPayload> {
    tasks
        .iter()
        .filter_map(|task| {
            let payload = task
                .payload_json
                .as_deref()
                .and_then(|raw| TaskPayload::from_json(raw).ok())?;
            Some((task.id.as_str(), payload))
        })
        .collect()
}

fn route_payload(payload: Option<&TaskPayload>) -> Option<&RouteTaskPayload> {
    match payload {
        Some(TaskPayload::Route(route)) => Some(route),
        _ => None,
    }
}

fn schema_payload(payload: Option<&TaskPayload>) -> Option<&SchemaTaskPayload> {
    match payload {
        Some(TaskPayload::Schema(schema)) => Some(schema),
        _ => None,
    }
}

fn requeue_reason(payload: Option<&TaskPayload>) -> Option<&str> {
    match payload {
        Some(TaskPayload::Requeue(requeue)) => Some(requeue.reason.as_str()),
        _ => None,
    }
}

/// Route identity from the payload, falling back to the task row columns.
fn route_identity(
    task: &Task,
    payload: Option<&RouteTaskPayload>,
) -> Option<(Method, String, Transport)> {
    if let Some(payload) = payload {
        return Some((payload.method, payload.path.clone(), payload.transport));
    }
    let (method, path) = task.target_key.split_once(' ')?;
    let method = Method::parse(method).ok()?;
    let transport = task
        .transport
        .as_deref()
        .and_then(|value| Transport::parse(value).ok())
        .unwrap_or(Transport::Http);
    Some((method, path.to_owned(), transport))
}

/// Canonical operation pointer for a route identity, honouring the static
/// fallback extension (`/x-static-fallback` rather than `/paths/GET ~1*`).
fn route_identity_pointer(transport: Transport, method: &str, path: &str) -> String {
    if transport == Transport::StaticFallback && path == STATIC_FALLBACK_PATH {
        static_fallback_pointer()
    } else {
        route_pointer(method, path)
    }
}

/// Classify one route, under the pointers that `assemble` emits. Everything the
/// workspace stores has the path as the source spells it, so the rows are made
/// with that and moved at the end.
fn classify_route(
    task: &Task,
    payload: Option<&TaskPayload>,
    stored: Option<&StoredFragment>,
    probes: &ProbeIndex,
    rows: &mut RowSet,
) {
    classify_stored_route(task, payload, stored, probes, rows);
    let route = match stored {
        Some(StoredFragment::Route { fragment, .. }) => {
            Some((fragment.method, fragment.path.clone(), fragment.transport))
        }
        _ => route_identity(task, route_payload(payload)),
    };
    if let Some((method, path, transport)) = route {
        let method = method.as_str();
        let base = route_identity_pointer(transport, method, &path);
        if base == route_pointer(method, &path) {
            rows.rebase(
                &task.id,
                &base,
                &route_pointer(method, &emitted_path(&path)),
            );
        }
    }
}

fn classify_stored_route(
    task: &Task,
    payload: Option<&TaskPayload>,
    stored: Option<&StoredFragment>,
    probes: &ProbeIndex,
    rows: &mut RowSet,
) {
    let payload = route_payload(payload);
    let identity = route_identity(task, payload);
    let stored_route = match stored {
        Some(StoredFragment::Route { fragment, kept }) => Some((fragment.as_ref(), kept)),
        _ => None,
    };
    let base = stored_route.map_or_else(
        || {
            identity.as_ref().map(|(method, path, transport)| {
                route_identity_pointer(*transport, method.as_str(), path)
            })
        },
        |(fragment, _)| Some(route_fragment_pointer(fragment)),
    );

    let kept_operation = stored_route
        .and_then(|(_, kept)| base.as_ref().and_then(|base| kept.get(base)))
        .map(String::as_str);
    let (status, reason, grade) = if let Some(grade) = kept_operation {
        (CompletenessStatus::Known, None, Some(grade))
    } else {
        match stored {
            Some(StoredFragment::Route { .. }) => (
                CompletenessStatus::Unknown,
                Some("operation element dropped".to_owned()),
                None,
            ),
            Some(StoredFragment::Schema { .. }) => (
                CompletenessStatus::Unknown,
                Some("verified fragment kind mismatch".to_owned()),
                None,
            ),
            Some(StoredFragment::Unreadable(reason)) => (
                CompletenessStatus::Unknown,
                Some(format!("unreadable stored fragment: {reason}")),
                None,
            ),
            None => match task.status {
                TaskStatus::Done => (
                    CompletenessStatus::Unknown,
                    Some("done without a verified fragment".to_owned()),
                    None,
                ),
                TaskStatus::Excluded => (
                    CompletenessStatus::Unknown,
                    Some("task excluded".to_owned()),
                    None,
                ),
                TaskStatus::Pending => (
                    CompletenessStatus::Unknown,
                    Some("task pending".to_owned()),
                    None,
                ),
                TaskStatus::Claimed => (
                    CompletenessStatus::Unknown,
                    Some("task claimed".to_owned()),
                    None,
                ),
            },
        }
    };
    rows.push(
        &task.id,
        CAPABILITY_OPERATION,
        status,
        reason,
        base.clone(),
        grade,
    );

    classify_handler_schema(&task.id, payload, base.clone(), rows);

    let Some((fragment, kept)) = stored_route else {
        classify_route_without_fragment(&task.id, identity.as_ref(), base.as_ref(), rows);
        return;
    };

    classify_security(payload, fragment, kept, rows);
    classify_request_body(fragment, kept, rows);
    classify_path_parameters(fragment, kept, rows);
    classify_response_schema(fragment, kept, rows);
    classify_live_verification(fragment, kept, probes, rows);
}

/// Capability rows for a route task with no verified fragment.
///
/// Every route capability is represented so per-capability rates include
/// this route as missing (`unknown`) rather than silently omitting it.
/// Capabilities that provably cannot apply to the known identity (method,
/// path template, transport) are `not_applicable` instead.
fn classify_route_without_fragment(
    subject: &str,
    identity: Option<&(Method, String, Transport)>,
    base: Option<&String>,
    rows: &mut RowSet,
) {
    let reason = Some("no verified fragment".to_owned());
    let template = identity.map(|(_, path, _)| normalize_path_template(path));

    rows.push(
        subject,
        CAPABILITY_SECURITY,
        CompletenessStatus::Unknown,
        reason.clone(),
        base.map(|base| append_token(base, "security")),
        None,
    );

    let (status, detail) = match identity {
        Some((method, _, _)) if matches!(method, Method::Get | Method::Head) => (
            CompletenessStatus::NotApplicable,
            Some(format!("{} has no request body", method.as_str())),
        ),
        _ => (CompletenessStatus::Unknown, reason.clone()),
    };
    rows.push(
        subject,
        CAPABILITY_REQUEST_BODY,
        status,
        detail,
        base.map(|base| append_token(base, "requestBody")),
        None,
    );

    let (status, detail) = match &template {
        Some(template) if template.parameters.is_empty() => (
            CompletenessStatus::NotApplicable,
            Some("no path parameters".to_owned()),
        ),
        _ => (CompletenessStatus::Unknown, reason.clone()),
    };
    rows.push(
        subject,
        CAPABILITY_PATH_PARAMETERS,
        status,
        detail,
        base.map(|base| append_token(base, "parameters")),
        None,
    );

    rows.push(
        subject,
        CAPABILITY_RESPONSE_SCHEMA,
        CompletenessStatus::Unknown,
        reason.clone(),
        base.map(|base| append_token(base, "responses")),
        None,
    );

    let (status, detail) = match identity {
        Some((_, _, transport)) if *transport != Transport::Http => (
            CompletenessStatus::NotApplicable,
            Some(format!(
                "{} transport is not probed by the HTTP probe plan",
                transport.as_str()
            )),
        ),
        _ => (CompletenessStatus::Unknown, reason),
    };
    rows.push(
        subject,
        CAPABILITY_LIVE_VERIFICATION,
        status,
        detail,
        base.cloned(),
        None,
    );
}

fn classify_security(
    payload: Option<&RouteTaskPayload>,
    fragment: &RouteFragment,
    kept: &BTreeMap<String, String>,
    rows: &mut RowSet,
) {
    let base = route_fragment_pointer(fragment);
    let pointer = append_token(&base, "security");
    let (status, reason, grade) = if let Some(grade) = kept.get(&pointer) {
        (CompletenessStatus::Known, None, Some(grade.as_str()))
    } else if fragment.security.is_some() {
        (
            CompletenessStatus::Unknown,
            Some("security requirement dropped".to_owned()),
            None,
        )
    } else {
        match payload.and_then(|payload| payload.security) {
            Some(hint) if !hint.requires_auth => (
                // The adapter read the handler's explicit `requires_auth =
                // False` from source. A RouteFragment has no "no auth" element
                // to cite, so this is expected known metadata with no
                // fragment evidence grade rather than an absent element.
                CompletenessStatus::Known,
                Some("explicit no-auth (requires_auth=false)".to_owned()),
                None,
            ),
            Some(_) => (
                CompletenessStatus::Unknown,
                Some("auth required but no security requirement documented".to_owned()),
                None,
            ),
            None => (
                CompletenessStatus::Unknown,
                Some("no security hint or requirement".to_owned()),
                None,
            ),
        }
    };
    rows.push(
        &fragment.task_id,
        CAPABILITY_SECURITY,
        status,
        reason,
        Some(pointer),
        grade,
    );
}

fn missing_property_pointers(
    prefix: &str,
    properties: &BTreeMap<String, PropertyDraft>,
    kept: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut missing = Vec::new();
    for (name, property) in properties {
        collect_missing_property(append_token(prefix, name), property, kept, &mut missing);
    }
    missing
}

/// Collect `pointer` (and nested properties/items) when not kept.
fn collect_missing_property(
    pointer: String,
    property: &PropertyDraft,
    kept: &BTreeMap<String, String>,
    missing: &mut Vec<String>,
) {
    if !kept.contains_key(&pointer) {
        missing.push(pointer.clone());
    }
    let mut constraints = Vec::new();
    flatten_constraints(
        &pointer,
        None,
        &property.constraints,
        property.pattern.as_deref(),
        &mut constraints,
    );
    let dropped = constraints.into_iter().map(|element| element.pointer);
    missing.extend(dropped.filter(|pointer| !kept.contains_key(pointer)));
    if !property.properties.is_empty() {
        let properties = append_token(&pointer, "properties");
        for (name, nested) in &property.properties {
            collect_missing_property(append_token(&properties, name), nested, kept, missing);
        }
    }
    if let Some(items) = &property.items {
        collect_missing_property(append_token(&pointer, "items"), items, kept, missing);
    }
}

fn classify_request_body(
    fragment: &RouteFragment,
    kept: &BTreeMap<String, String>,
    rows: &mut RowSet,
) {
    let base = route_fragment_pointer(fragment);
    let pointer = append_token(&base, "requestBody");
    let (status, reason, grade) = if let Some(body) = &fragment.request_body {
        match kept.get(&pointer) {
            Some(grade) => {
                let missing = missing_property_pointers(
                    &append_token(&pointer, "properties"),
                    &body.properties,
                    kept,
                );
                if missing.is_empty() {
                    (CompletenessStatus::Known, None, Some(grade.as_str()))
                } else {
                    (
                        CompletenessStatus::Unknown,
                        Some(format!("dropped inline fields: {}", bounded(&missing))),
                        None,
                    )
                }
            }
            None => (
                CompletenessStatus::Unknown,
                Some("request body dropped".to_owned()),
                None,
            ),
        }
    } else if matches!(fragment.method, Method::Get | Method::Head) {
        (
            CompletenessStatus::NotApplicable,
            Some(format!("{} has no request body", fragment.method.as_str())),
            None,
        )
    } else {
        (
            CompletenessStatus::Unknown,
            Some("no request body documented".to_owned()),
            None,
        )
    };
    rows.push(
        &fragment.task_id,
        CAPABILITY_REQUEST_BODY,
        status,
        reason,
        Some(pointer),
        grade,
    );
}

fn classify_path_parameters(
    fragment: &RouteFragment,
    kept: &BTreeMap<String, String>,
    rows: &mut RowSet,
) {
    let base = route_fragment_pointer(fragment);
    let parameters = append_token(&base, "parameters");
    let template = normalize_path_template(&fragment.path);
    let (status, reason, grade) = if !template.is_expressible() {
        let issues: Vec<String> = template
            .unsupported
            .iter()
            .map(|issue| format!("{} ({})", issue.form, issue.reason))
            .collect();
        (
            CompletenessStatus::Unknown,
            Some(format!("unsupported path template: {}", bounded(&issues))),
            None,
        )
    } else if template.parameters.is_empty() {
        (
            CompletenessStatus::NotApplicable,
            Some("no path parameters".to_owned()),
            None,
        )
    } else {
        let mut missing = Vec::new();
        let mut dropped = Vec::new();
        let mut grades = Vec::new();
        for name in &template.parameters {
            match fragment.parameters.iter().position(|parameter| {
                parameter.name == *name && parameter.location == ParameterLocation::Path
            }) {
                Some(index) => {
                    let pointer = append_token(&parameters, &index.to_string());
                    match kept.get(&pointer) {
                        Some(grade) => grades.push(grade.as_str()),
                        None => dropped.push(name.clone()),
                    }
                }
                None => missing.push(name.clone()),
            }
        }
        if !missing.is_empty() {
            (
                CompletenessStatus::Unknown,
                Some(format!(
                    "undocumented path parameters: {}",
                    bounded(&missing)
                )),
                None,
            )
        } else if !dropped.is_empty() {
            (
                CompletenessStatus::Unknown,
                Some(format!("dropped path parameters: {}", bounded(&dropped))),
                None,
            )
        } else {
            (CompletenessStatus::Known, None, weakest_grade(&grades))
        }
    };
    rows.push(
        &fragment.task_id,
        CAPABILITY_PATH_PARAMETERS,
        status,
        reason,
        Some(parameters),
        grade,
    );
}

fn classify_response_schema(
    fragment: &RouteFragment,
    kept: &BTreeMap<String, String>,
    rows: &mut RowSet,
) {
    let base = route_fragment_pointer(fragment);
    let responses = append_token(&base, "responses");
    let mut known_grades = Vec::new();
    let mut unknown_reasons = Vec::new();
    let mut applicable = 0usize;
    for (status, response) in &fragment.responses {
        let pointer = append_token(&responses, status);
        if response.has_schema() {
            applicable += 1;
            match kept.get(&pointer) {
                Some(grade) => {
                    known_grades.push(grade.as_str());
                    let mut missing = missing_property_pointers(
                        &append_token(&pointer, "properties"),
                        &response.properties,
                        kept,
                    );
                    if let Some(items) = &response.items {
                        collect_missing_property(
                            append_token(&pointer, "items"),
                            items,
                            kept,
                            &mut missing,
                        );
                    }
                    let headers = append_token(&pointer, "headers");
                    for (name, header) in &response.headers {
                        collect_missing_property(
                            append_token(&headers, name),
                            header,
                            kept,
                            &mut missing,
                        );
                    }
                    if !missing.is_empty() {
                        unknown_reasons.push(format!(
                            "{status} dropped inline fields: {}",
                            bounded(&missing)
                        ));
                    }
                }
                None => unknown_reasons.push(format!("{status} response dropped")),
            }
            continue;
        }
        if fragment.method == Method::Head || status_has_no_content(status) {
            continue;
        }
        applicable += 1;
        unknown_reasons.push(format!("{status} without a body schema"));
    }
    let (status, reason, grade) = if !unknown_reasons.is_empty() {
        (
            CompletenessStatus::Unknown,
            Some(format!("response issues: {}", bounded(&unknown_reasons))),
            None,
        )
    } else if !known_grades.is_empty() {
        (
            CompletenessStatus::Known,
            None,
            weakest_grade(&known_grades),
        )
    } else if applicable == 0 && !fragment.responses.is_empty() {
        (
            CompletenessStatus::NotApplicable,
            Some("no response can carry a body".to_owned()),
            None,
        )
    } else {
        (
            CompletenessStatus::Unknown,
            Some("no responses documented".to_owned()),
            None,
        )
    };
    rows.push(
        &fragment.task_id,
        CAPABILITY_RESPONSE_SCHEMA,
        status,
        reason,
        Some(responses),
        grade,
    );
}

fn classify_handler_schema(
    subject: &str,
    payload: Option<&RouteTaskPayload>,
    pointer: Option<String>,
    rows: &mut RowSet,
) {
    let Some(payload) = payload else {
        rows.push(
            subject,
            CAPABILITY_HANDLER_SCHEMA,
            CompletenessStatus::Unknown,
            Some("route task payload unavailable".to_owned()),
            pointer,
            None,
        );
        return;
    };
    let (status, reason) = if payload.source_spans.handler_span.is_none() {
        (
            CompletenessStatus::NotApplicable,
            Some("no handler citation".to_owned()),
        )
    } else {
        match payload.schema_seed_unknown {
            Some(true) => (
                CompletenessStatus::Unknown,
                Some("handler schema seeds unknown".to_owned()),
            ),
            Some(false) => (
                CompletenessStatus::Known,
                Some(format!(
                    "handler schema seeds recorded: {}",
                    payload.schema_seeds.len()
                )),
            ),
            None => (
                CompletenessStatus::Unknown,
                Some("handler seed analysis not recorded".to_owned()),
            ),
        }
    };
    rows.push(
        subject,
        CAPABILITY_HANDLER_SCHEMA,
        status,
        reason,
        pointer,
        None,
    );
}

fn classify_live_verification(
    fragment: &RouteFragment,
    kept: &BTreeMap<String, String>,
    probes: &ProbeIndex,
    rows: &mut RowSet,
) {
    let base = route_fragment_pointer(fragment);
    let observed = observed_count(kept);
    let (status, reason, grade) = if let Some(count) = observed {
        (
            CompletenessStatus::Known,
            Some(format!("observed:{count}")),
            Some("observed"),
        )
    } else if fragment.transport != Transport::Http {
        (
            CompletenessStatus::NotApplicable,
            Some(format!(
                "{} transport is not probed by the HTTP probe plan",
                fragment.transport.as_str()
            )),
            None,
        )
    } else {
        match probes.coverage(fragment.method, &fragment.path) {
            ProbeCoverage::Confirmed => {
                (CompletenessStatus::Known, Some("probed".to_owned()), None)
            }
            ProbeCoverage::Failed => (
                CompletenessStatus::Unknown,
                Some("probe step failed".to_owned()),
                None,
            ),
            ProbeCoverage::NotCovered if !probes.has_summary => (
                CompletenessStatus::Unknown,
                Some("probe summary unavailable".to_owned()),
                None,
            ),
            ProbeCoverage::NotCovered => (
                CompletenessStatus::Unknown,
                Some("not covered by any probe run".to_owned()),
                None,
            ),
            ProbeCoverage::NotRun => (
                CompletenessStatus::Unknown,
                Some("no probe run".to_owned()),
                None,
            ),
        }
    };
    rows.push(
        &fragment.task_id,
        CAPABILITY_LIVE_VERIFICATION,
        status,
        reason,
        Some(base),
        grade,
    );
}

fn classify_schema(
    task: &Task,
    payload: Option<&TaskPayload>,
    stored: Option<&StoredFragment>,
    referenced: &BTreeSet<String>,
    reachability: RouteReachability,
    rows: &mut RowSet,
) {
    let payload = schema_payload(payload);
    let name = payload
        .map(|payload| payload.schema_name.clone())
        .unwrap_or_else(|| task.target_key.clone());
    let base = schema_pointer(&name);
    let exclusion = payload.and_then(|payload| payload.excluded_reason.as_deref());
    let unreachable =
        task.status == TaskStatus::Excluded && exclusion == Some(REASON_UNREACHABLE_SCHEMA);

    let (status, reason, grade) = match task.status {
        TaskStatus::Done => match stored {
            Some(StoredFragment::Schema { kept, .. }) if kept.contains_key(&base) => (
                CompletenessStatus::Known,
                None,
                kept.get(&base).map(String::as_str),
            ),
            Some(StoredFragment::Schema { .. }) => (
                CompletenessStatus::Unknown,
                Some("schema declaration dropped".to_owned()),
                None,
            ),
            Some(StoredFragment::Route { .. }) => (
                CompletenessStatus::Unknown,
                Some("verified fragment kind mismatch".to_owned()),
                None,
            ),
            Some(StoredFragment::Unreadable(reason)) => (
                CompletenessStatus::Unknown,
                Some(format!("unreadable stored fragment: {reason}")),
                None,
            ),
            None => (
                CompletenessStatus::Unknown,
                Some("done without a verified fragment".to_owned()),
                None,
            ),
        },
        TaskStatus::Excluded => {
            if unreachable {
                (
                    CompletenessStatus::Absent,
                    Some("not reachable from any route".to_owned()),
                    None,
                )
            } else {
                (
                    CompletenessStatus::Unknown,
                    Some(exclusion.unwrap_or("unknown").to_owned()),
                    None,
                )
            }
        }
        TaskStatus::Pending => (
            CompletenessStatus::Unknown,
            Some("task pending".to_owned()),
            None,
        ),
        TaskStatus::Claimed => (
            CompletenessStatus::Unknown,
            Some("task claimed".to_owned()),
            None,
        ),
    };
    rows.push(
        &task.id,
        CAPABILITY_SCHEMA,
        status,
        reason,
        Some(base.clone()),
        grade,
    );

    classify_fields(&task.id, payload, stored, &base, unreachable, rows);
    let (status, reason) = if referenced.contains(&name) {
        (
            CompletenessStatus::Known,
            Some("referenced by a route".to_owned()),
        )
    } else if unreachable {
        (
            CompletenessStatus::Absent,
            Some("not reachable from any route".to_owned()),
        )
    } else if reachability.is_complete() {
        (
            CompletenessStatus::Absent,
            Some("no route references it".to_owned()),
        )
    } else {
        (
            CompletenessStatus::Unknown,
            Some(reachability.block_reason().to_owned()),
        )
    };
    rows.push(
        &task.id,
        CAPABILITY_REFERENCED_BY_ROUTES,
        status,
        reason,
        Some(base),
        None,
    );
}

fn classify_fields(
    subject: &str,
    payload: Option<&SchemaTaskPayload>,
    stored: Option<&StoredFragment>,
    base: &str,
    unreachable: bool,
    rows: &mut RowSet,
) {
    let properties = append_token(base, "properties");
    if unreachable {
        rows.push(
            subject,
            CAPABILITY_FIELDS,
            CompletenessStatus::Absent,
            Some("schema not reachable from any route".to_owned()),
            Some(properties),
            None,
        );
        return;
    }
    let Some(StoredFragment::Schema { fragment, kept }) = stored else {
        rows.push(
            subject,
            CAPABILITY_FIELDS,
            CompletenessStatus::Unknown,
            Some("schema not documented".to_owned()),
            Some(properties),
            None,
        );
        return;
    };
    if fragment.properties.is_empty() && fragment.constraints.is_empty() {
        rows.push(
            subject,
            CAPABILITY_FIELDS,
            CompletenessStatus::NotApplicable,
            Some("schema has no properties".to_owned()),
            Some(properties),
            None,
        );
        return;
    }
    let structural = structural_schema_pointers(fragment);
    let dropped: Vec<String> = structural
        .iter()
        .filter(|pointer| *pointer != base && !kept.contains_key(*pointer))
        .cloned()
        .collect();
    let metadata: BTreeSet<&str> = payload
        .map(|payload| {
            payload
                .source_spans
                .property_metadata
                .keys()
                .map(String::as_str)
                .collect()
        })
        .unwrap_or_default();
    let missing_metadata: Vec<String> = fragment
        .properties
        .keys()
        .filter(|name| !metadata.contains(name.as_str()))
        .cloned()
        .collect();
    if !dropped.is_empty() {
        rows.push(
            subject,
            CAPABILITY_FIELDS,
            CompletenessStatus::Unknown,
            Some(format!("dropped fields: {}", bounded(&dropped))),
            Some(properties),
            None,
        );
    } else if !missing_metadata.is_empty() {
        rows.push(
            subject,
            CAPABILITY_FIELDS,
            CompletenessStatus::Unknown,
            Some(format!(
                "field metadata missing: {}",
                bounded(&missing_metadata)
            )),
            Some(properties),
            None,
        );
    } else {
        let grades: Vec<&str> = structural
            .iter()
            .filter(|pointer| *pointer != base)
            .filter_map(|pointer| kept.get(pointer).map(String::as_str))
            .collect();
        rows.push(
            subject,
            CAPABILITY_FIELDS,
            CompletenessStatus::Known,
            None,
            Some(properties),
            weakest_grade(&grades),
        );
    }
}

fn classify_exclusion(
    task: &Task,
    payload: Option<&TaskPayload>,
    route_ids: &HashSet<RouteKey>,
    seen_exclusions: &mut HashSet<RouteKey>,
    rows: &mut RowSet,
) {
    if !task.id.starts_with("exclude:") {
        return;
    }
    let reason = requeue_reason(payload).unwrap_or("unknown");
    if reason == crate::adapters::REASON_TEST_CODE {
        // Skipped test sources are not operations.
        return;
    }
    let identity = task_route_key(task);
    if let Some(identity) = identity.as_ref() {
        if route_ids.contains(identity) {
            // One row per canonical route: the route task's own rows win.
            return;
        }
        if !seen_exclusions.insert(*identity) {
            // A duplicate exclusion row for a canonical route already
            // represented here (the report's `unaccounted` bucket): it adds
            // no distinct operation row.
            return;
        }
    }
    // An excluded route is never emitted, and its path can hold a marker such as
    // `<unsupported-path>`, so it keeps the stored pointer.
    let pointer = task.target_key.split_once(' ').and_then(|(method, path)| {
        Method::parse(method)
            .ok()
            .map(|method| route_pointer(method.as_str(), path))
    });
    let (status, reason) = if exclusion_blocks_reachability(reason) {
        (CompletenessStatus::Unknown, reason.to_owned())
    } else {
        // Positively not an API operation (served file/asset service, or
        // skipped test code): nothing to document here.
        (
            CompletenessStatus::NotApplicable,
            format!("non-API route ({reason})"),
        )
    };
    rows.push(
        &task.id,
        CAPABILITY_OPERATION,
        status,
        Some(reason),
        pointer,
        None,
    );
}

fn classify_adapter(meta: Option<&Meta>, rows: &mut RowSet) {
    let (status, reason) = match meta {
        None => (
            CompletenessStatus::Unknown,
            Some("workspace metadata unavailable".to_owned()),
        ),
        Some(meta) => match serde_json::from_str::<Vec<String>>(&meta.adapters_json) {
            Ok(adapters) if adapters.is_empty() => (
                CompletenessStatus::NotApplicable,
                Some("no built-in adapter matched".to_owned()),
            ),
            Ok(adapters) => (
                CompletenessStatus::Known,
                Some(format!("adapters: {}", adapters.join(", "))),
            ),
            Err(_) => (
                CompletenessStatus::Unknown,
                Some("adapter metadata unreadable".to_owned()),
            ),
        },
    };
    rows.push(
        WORKSPACE_SUBJECT,
        CAPABILITY_ADAPTER,
        status,
        reason,
        None,
        None,
    );
}

fn referenced_schema_names(
    stored: &BTreeMap<String, StoredFragment>,
    payloads: &BTreeMap<&str, TaskPayload>,
) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for fragment in stored.values() {
        let StoredFragment::Route { fragment, .. } = fragment else {
            continue;
        };
        if let Some(body) = &fragment.request_body
            && let Some(name) = &body.schema_ref
        {
            names.insert(name.clone());
        }
        for response in fragment.responses.values() {
            if let Some(name) = response.schema_name() {
                names.insert(name.to_owned());
            }
        }
    }
    for payload in payloads.values() {
        if let TaskPayload::Route(route) = payload {
            names.extend(route.source_spans.nearby_schema_spans.keys().cloned());
        }
    }
    names
}

/// One executed probe step's stored outcome.
#[derive(Debug, Clone, Default)]
struct ProbeStep {
    status: Option<u16>,
    status_matched: bool,
    error: Option<String>,
}

impl ProbeStep {
    /// A step confirms the operation only when it got a response, matched
    /// the expected status, and recorded no error.
    fn confirmed(&self) -> bool {
        self.status.is_some() && self.status_matched && self.error.is_none()
    }
}

/// Coverage of one route by the stored probe runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeCoverage {
    /// No probe run exists at all.
    NotRun,
    /// Probe runs exist but no step targeted this route.
    NotCovered,
    /// At least one covering step got a matching response without error.
    Confirmed,
    /// Covering steps exist but none succeeded.
    Failed,
}

/// Bounded index of route fields a schema is referenced from, plus probe steps.
#[derive(Default)]
struct ProbeIndex {
    runs: usize,
    has_summary: bool,
    steps: BTreeMap<(String, String), Vec<ProbeStep>>,
}

impl ProbeIndex {
    fn from_runs(runs: &[ProbeRun]) -> Self {
        let mut index = Self::default();
        for run in runs {
            index.runs += 1;
            let Some(raw) = run.summary_json.as_deref() else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
                continue;
            };
            let Some(steps) = value.get("steps").and_then(serde_json::Value::as_array) else {
                continue;
            };
            index.has_summary = true;
            let ambiguous = value.get("ambiguous_steps");
            for step in steps {
                if is_ambiguous(ambiguous, step.get("name")) {
                    continue;
                }
                // A refusal of invalid input does not confirm the operation.
                if step.get("negative").is_some_and(|value| !value.is_null()) {
                    continue;
                }
                let method = step.get("method").and_then(serde_json::Value::as_str);
                let path = step
                    .get("path_template")
                    .and_then(serde_json::Value::as_str);
                if let (Some(method), Some(path)) = (method, path) {
                    index
                        .steps
                        .entry((method.to_ascii_uppercase(), path_skeleton(path)))
                        .or_default()
                        .push(ProbeStep {
                            status: step
                                .get("status")
                                .and_then(serde_json::Value::as_u64)
                                .and_then(|status| u16::try_from(status).ok()),
                            status_matched: step
                                .get("status_matched")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false),
                            error: step
                                .get("error")
                                .filter(|error| !error.is_null())
                                .map(ToString::to_string),
                        });
                }
            }
        }
        index
    }

    fn coverage(&self, method: Method, path: &str) -> ProbeCoverage {
        if self.runs == 0 {
            return ProbeCoverage::NotRun;
        }
        let key = (method.as_str().to_ascii_uppercase(), path_skeleton(path));
        let Some(steps) = self.steps.get(&key) else {
            return ProbeCoverage::NotCovered;
        };
        if steps.iter().any(ProbeStep::confirmed) {
            ProbeCoverage::Confirmed
        } else {
            ProbeCoverage::Failed
        }
    }
}

/// Whether a recorded step fitted several stored routes, given the run's
/// `ambiguous_steps`. It does not say which of them answered.
pub(crate) fn is_ambiguous(
    ambiguous: Option<&serde_json::Value>,
    step: Option<&serde_json::Value>,
) -> bool {
    ambiguous
        .and_then(serde_json::Value::as_array)
        .zip(step)
        .is_some_and(|(names, step)| names.contains(step))
}

/// Name-independent path skeleton for probe/route matching.
///
/// Probe plans address saved variables as `{{name}}` while route fragments
/// spell templates as `{name}`, `:name`, `{name:regex}` or `:name(regex)`.
/// Collapse the double-brace form, normalize the template with the same rules
/// the adapters use, then replace every template expression with `{}` so only
/// the path shape is compared.
fn path_skeleton(path: &str) -> String {
    let mut collapsed = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(start) = rest.find("{{") {
        let Some(end) = rest[start + 2..].find("}}") else {
            break;
        };
        collapsed.push_str(&rest[..start]);
        collapsed.push('{');
        collapsed.push_str(&rest[start + 2..start + 2 + end]);
        collapsed.push('}');
        rest = &rest[start + 2 + end + 2..];
    }
    collapsed.push_str(rest);

    let normalized = normalize_path_template(&collapsed).path;
    let mut skeleton = String::with_capacity(normalized.len());
    let mut chars = normalized.chars();
    while let Some(ch) = chars.next() {
        if ch == '{' {
            for inner in chars.by_ref() {
                if inner == '}' {
                    break;
                }
            }
            skeleton.push_str("{}");
        } else {
            skeleton.push(ch);
        }
    }
    skeleton
}

#[derive(Default)]
struct RowSet {
    rows: BTreeMap<(String, String), (CompletenessRow, Option<String>)>,
}

impl RowSet {
    fn push(
        &mut self,
        subject: &str,
        capability: &str,
        status: CompletenessStatus,
        reason: Option<String>,
        pointer: Option<String>,
        grade: Option<&str>,
    ) {
        let row = CompletenessRow {
            subject: subject.to_owned(),
            capability: capability.to_owned(),
            status,
            reason,
            pointer,
            stored_pointer: None,
        };
        self.rows.insert(
            (row.subject.clone(), row.capability.clone()),
            (row, grade.map(str::to_owned)),
        );
    }

    /// Move the rows of `subject` from the route base `stored` to `emitted`.
    fn rebase(&mut self, subject: &str, stored: &str, emitted: &str) {
        if stored == emitted {
            return;
        }
        let first = (subject.to_owned(), String::new());
        for (_, (row, _)) in self
            .rows
            .range_mut(first..)
            .take_while(|((owner, _), _)| owner == subject)
        {
            if let Some(pointer) = &row.pointer
                && let Some(moved) = rebase(stored, emitted, pointer)
            {
                row.stored_pointer = row.pointer.replace(moved);
            }
            // A reason can list the pointers of dropped fields.
            if let Some(reason) = &mut row.reason {
                *reason = reason.replace(&format!("{stored}/"), &format!("{emitted}/"));
            }
        }
    }

    fn finish(self) -> CompletenessReport {
        let mut by_status = BTreeMap::from([
            ("absent".to_owned(), 0usize),
            ("known".to_owned(), 0),
            ("not_applicable".to_owned(), 0),
            ("unknown".to_owned(), 0),
        ]);
        let mut by_capability: BTreeMap<String, CompletenessTally> = BTreeMap::new();
        let mut totals = CompletenessTally::default();
        let mut rows = Vec::with_capacity(self.rows.len());
        for (row, grade) in self.rows.into_values() {
            *by_status.entry(row.status.as_str().to_owned()).or_default() += 1;
            by_capability
                .entry(row.capability.clone())
                .or_default()
                .record(row.status, grade.as_deref(), row.reason.as_deref());
            totals.record(row.status, grade.as_deref(), row.reason.as_deref());
            rows.push(row);
        }
        for tally in by_capability.values_mut() {
            tally.finish();
        }
        totals.finish();
        CompletenessReport {
            rows,
            by_status,
            by_capability,
            totals,
        }
    }
}

fn status_has_no_content(status: &str) -> bool {
    let Ok(code) = status.parse::<u16>() else {
        // `default`, ranges (`2XX`) and extensions stay applicable.
        return false;
    };
    (100..200).contains(&code) || code == 204 || code == 304
}

/// Structural schema pointers (declaration, properties, items, constraints) without
/// description annotations.
fn structural_schema_pointers(schema: &SchemaFragment) -> Vec<String> {
    let elements = flatten_schema_fragment(schema);
    let all: BTreeSet<String> = elements
        .iter()
        .map(|element| element.pointer.clone())
        .collect();
    let descriptions: BTreeSet<String> = all
        .iter()
        .filter(|pointer| {
            pointer
                .rsplit_once('/')
                .is_some_and(|(parent, token)| token == "description" && all.contains(parent))
        })
        .cloned()
        .collect();
    elements
        .into_iter()
        .map(|element| element.pointer)
        .filter(|pointer| !descriptions.contains(pointer))
        .collect()
}

fn observed_count(kept: &BTreeMap<String, String>) -> Option<u32> {
    kept.values()
        .filter_map(|grade| grade.strip_prefix("observed:"))
        .filter_map(|count| count.parse::<u32>().ok())
        .max()
}

fn normalize_grade(grade: &str) -> &str {
    if grade.starts_with("observed:") {
        return "observed";
    }
    match grade {
        "static" | "cited" | "inferred" => grade,
        _ => "unspecified",
    }
}

/// Evidence-strength order matching [`crate::core::evidence::merge_evidence`]:
/// `inferred` is the identity (weakest), then `cited`, `static`, `observed`;
/// an unspecified grade ranks last so a real grade always wins.
fn grade_rank(grade: &str) -> u8 {
    match normalize_grade(grade) {
        "inferred" => 0,
        "cited" => 1,
        "static" => 2,
        "observed" => 3,
        _ => 4,
    }
}

/// Weakest (most conservative) grade in `grades`, preserving its spelling.
fn weakest_grade<'a>(grades: &[&'a str]) -> Option<&'a str> {
    grades.iter().copied().min_by_key(|grade| grade_rank(grade))
}

/// Join at most five items for a stable, bounded reason string.
fn bounded(items: &[String]) -> String {
    const MAX: usize = 5;
    if items.is_empty() {
        return "(none)".to_owned();
    }
    let mut out = items
        .iter()
        .take(MAX)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > MAX {
        out.push_str(&format!(" (+{} more)", items.len() - MAX));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::AdapterProperty;
    use crate::adapters::SecurityHint;
    use crate::app::{KeptElementRecord, TaskSourceSpans};
    use crate::core::discovery::DiscoverySource;
    use crate::core::fragment::{
        Citation, ParameterDraft, PropertyDraft, RequestBodyDraft, ResponseDraft, SchemaType,
        SecurityDraft, SourceKind,
    };
    use crate::io::store::TaskStatus;

    fn citation(line: u32) -> Citation {
        Citation {
            file: "src/server.rs".to_owned(),
            start_line: line,
            end_line: line,
            snippet: format!("line {line}"),
        }
    }

    fn response_with_schema() -> ResponseDraft {
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: Some("RunSummary".to_owned()),
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation(10),
            description: None,
        }
    }

    fn response_without_schema() -> ResponseDraft {
        ResponseDraft {
            items: None,
            content_type: None,
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation(11),
            description: None,
        }
    }

    fn route_fragment(method: Method, path: &str) -> RouteFragment {
        RouteFragment {
            task_id: format!("route:{} {}", method.as_str(), path),
            method,
            operation_id: None,
            path: path.to_owned(),
            transport: Transport::Http,
            operation_citation: citation(1),
            handler_citation: citation(2),
            summary: None,
            description: None,
            security: None,
            parameters: Vec::new(),
            request_body: None,
            responses: BTreeMap::from([("200".to_owned(), response_with_schema())]),
        }
    }

    fn route_payload(fragment: &RouteFragment, security: Option<bool>) -> RouteTaskPayload {
        RouteTaskPayload {
            task_id: fragment.task_id.clone(),
            method: fragment.method,
            path: fragment.path.clone(),
            transport: fragment.transport,
            discovery_source: DiscoverySource::AdapterStatic,
            source_spans: TaskSourceSpans::for_route(
                citation(1),
                Some(citation(2)),
                BTreeMap::new(),
            ),
            schema_index: Vec::new(),
            security: security.map(|requires_auth| SecurityHint { requires_auth }),
            view_name: None,
            path_constraints: BTreeMap::new(),
            schema_seeds: Vec::new(),
            schema_seed_unknown: Some(false),
            excluded_reason: None,
        }
    }

    fn route_task(fragment: &RouteFragment, payload: &RouteTaskPayload) -> Task {
        let mut task = Task::pending(
            fragment.task_id.clone(),
            TaskKind::Route,
            format!("{} {}", fragment.method.as_str(), fragment.path),
        );
        task.transport = Some(fragment.transport.as_str().to_owned());
        task.discovery_source = Some(DiscoverySource::AdapterStatic.as_str().to_owned());
        task.status = TaskStatus::Done;
        task.payload_json = Some(
            TaskPayload::Route(payload.clone())
                .to_json()
                .expect("payload"),
        );
        task
    }

    fn verified_route(fragment: &RouteFragment, kept: &[(&str, &str)]) -> VerifiedFragment {
        let evidence = FragmentEvidence {
            task_id: fragment.task_id.clone(),
            kind: "route".to_owned(),
            target_key: format!("{} {}", fragment.method.as_str(), fragment.path),
            kept: kept
                .iter()
                .map(|(pointer, evidence)| KeptElementRecord {
                    pointer: (*pointer).to_owned(),
                    element_kind: "operation".to_owned(),
                    evidence: (*evidence).to_owned(),
                    citation: None,
                    depends_on: Vec::new(),
                    gate_verified: false,
                    dependency_status: None,
                })
                .collect(),
        };
        VerifiedFragment {
            task_id: fragment.task_id.clone(),
            kind: "route".to_owned(),
            target_key: format!("{} {}", fragment.method.as_str(), fragment.path),
            fragment_json: serde_json::to_string(&DraftFragment::Route(Box::new(fragment.clone())))
                .expect("fragment json"),
            evidence_json: serde_json::to_string(&evidence).expect("evidence json"),
            kept_element_count: kept.len(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: "2026-01-01T00:00:00Z".to_owned(),
        }
    }

    fn schema_fragment(name: &str, properties: &[&str]) -> SchemaFragment {
        SchemaFragment {
            constraints: crate::core::fragment::Constraints::default(),
            schema_type: crate::core::fragment::SchemaType::Object,
            task_id: format!("schema:{name}"),
            name: name.to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: citation(20),
            description: None,
            properties: properties
                .iter()
                .map(|property| {
                    (
                        (*property).to_owned(),
                        PropertyDraft {
                            constraints: crate::core::fragment::Constraints::default(),
                            pattern: None,
                            nullable: false,
                            schema_type: SchemaType::String,
                            format: None,
                            schema_ref: None,
                            required: true,
                            citation: citation(21),
                            description: None,
                            properties: BTreeMap::new(),
                            items: None,
                        },
                    )
                })
                .collect(),
        }
    }

    fn schema_task(
        name: &str,
        status: TaskStatus,
        excluded_reason: Option<&str>,
        metadata: &[&str],
    ) -> Task {
        let payload = TaskPayload::Schema(SchemaTaskPayload {
            task_id: format!("schema:{name}"),
            schema_name: name.to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            discovery_source: DiscoverySource::AdapterStatic,
            source_spans: TaskSourceSpans {
                declaration_span: Some(citation(20)),
                property_metadata: metadata
                    .iter()
                    .map(|property| {
                        (
                            (*property).to_owned(),
                            AdapterProperty::new(*property, *property, SchemaType::String, true),
                        )
                    })
                    .collect(),
                ..TaskSourceSpans::default()
            },
            schema_index: Vec::new(),
            excluded_reason: excluded_reason.map(str::to_owned),
        });
        let mut task = Task::pending(format!("schema:{name}"), TaskKind::Schema, name.to_owned());
        task.status = status;
        task.payload_json = Some(payload.to_json().expect("schema payload"));
        task
    }

    fn verified_schema(fragment: &SchemaFragment, kept: &[(&str, &str)]) -> VerifiedFragment {
        let evidence = FragmentEvidence {
            task_id: fragment.task_id.clone(),
            kind: "schema".to_owned(),
            target_key: fragment.name.clone(),
            kept: kept
                .iter()
                .map(|(pointer, evidence)| KeptElementRecord {
                    pointer: (*pointer).to_owned(),
                    element_kind: "requestField".to_owned(),
                    evidence: (*evidence).to_owned(),
                    citation: None,
                    depends_on: Vec::new(),
                    gate_verified: false,
                    dependency_status: None,
                })
                .collect(),
        };
        VerifiedFragment {
            task_id: fragment.task_id.clone(),
            kind: "schema".to_owned(),
            target_key: fragment.name.clone(),
            fragment_json: serde_json::to_string(&DraftFragment::Schema(fragment.clone()))
                .expect("schema json"),
            evidence_json: serde_json::to_string(&evidence).expect("evidence json"),
            kept_element_count: kept.len(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: "2026-01-01T00:00:00Z".to_owned(),
        }
    }

    fn meta(adapters: &[&str]) -> Meta {
        Meta {
            adapters_json: serde_json::to_string(adapters).expect("adapters json"),
            ..Meta::default()
        }
    }

    fn exclusion_task(method: Method, path: &str, reason: &str) -> Task {
        let target = format!("{} {}", method.as_str(), path);
        let id = format!("exclude:{target}");
        let payload = TaskPayload::Requeue(crate::app::RequeuePayload::new(
            id.clone(),
            target.clone(),
            reason,
        ));
        let mut task = Task::pending(id, TaskKind::Requeue, target);
        task.status = TaskStatus::Excluded;
        task.payload_json = Some(payload.to_json().expect("requeue payload"));
        task
    }

    fn pointer(base: &str, tokens: &[&str]) -> String {
        tokens.iter().fold(base.to_owned(), |pointer, token| {
            append_token(&pointer, token)
        })
    }

    fn row<'a>(
        report: &'a CompletenessReport,
        subject: &str,
        capability: &str,
    ) -> &'a CompletenessRow {
        report
            .rows
            .iter()
            .find(|row| row.subject == subject && row.capability == capability)
            .unwrap_or_else(|| panic!("missing row {subject} / {capability}: {:?}", report.rows))
    }

    #[test]
    fn complete_route_draft_classifies_capabilities_known() {
        let mut fragment = route_fragment(Method::Post, "/api/runs/{id}");
        fragment.security = Some(SecurityDraft {
            scheme: "bearer".to_owned(),
            name: "operatorPasscode".to_owned(),
            header_name: None,
            citation: citation(3),
        });
        fragment.parameters = vec![ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "id".to_owned(),
            location: ParameterLocation::Path,
            required: true,
            schema_type: SchemaType::String,
            format: None,
            pattern: None,
            citation: citation(4),
            description: None,
        }];
        fragment.request_body = Some(RequestBodyDraft {
            content_type: "application/json".to_owned(),
            required: false,
            schema_ref: Some("CreateRunRequest".to_owned()),
            properties: BTreeMap::new(),
            citation: citation(5),
            description: None,
        });
        let payload = route_payload(&fragment, Some(false));
        let task = route_task(&fragment, &payload);
        let base = route_fragment_pointer(&fragment);
        let verified = verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["security"]), "cited"),
                (&pointer(&base, &["requestBody"]), "static"),
                (&pointer(&base, &["parameters", "0"]), "cited"),
                (&pointer(&base, &["responses", "200"]), "static"),
            ],
        );

        let report = derive_completeness(
            std::slice::from_ref(&task),
            &[verified],
            &[],
            Some(&meta(&["rust-axum"])),
        );

        for capability in [
            CAPABILITY_OPERATION,
            CAPABILITY_SECURITY,
            CAPABILITY_REQUEST_BODY,
            CAPABILITY_PATH_PARAMETERS,
            CAPABILITY_RESPONSE_SCHEMA,
            CAPABILITY_HANDLER_SCHEMA,
        ] {
            assert_eq!(
                row(&report, &task.id, capability).status,
                CompletenessStatus::Known,
                "{capability}"
            );
        }
        assert_eq!(
            row(&report, WORKSPACE_SUBJECT, CAPABILITY_ADAPTER).status,
            CompletenessStatus::Known
        );
        assert_eq!(
            row(&report, &task.id, CAPABILITY_LIVE_VERIFICATION).status,
            CompletenessStatus::Unknown
        );
        assert_eq!(report.totals.known, 7);
        assert_eq!(report.totals.unknown, 1);
        assert_eq!(report.totals.denominator, 8);
        assert_eq!(report.totals.documented_basis_points, 8750);
        assert_eq!(report.totals.by_grade.get("static"), Some(&3));
        assert_eq!(report.totals.by_grade.get("cited"), Some(&2));
        assert_eq!(report.totals.by_grade.get("unspecified"), Some(&2));
        assert_eq!(
            report.by_capability[CAPABILITY_OPERATION].documented_basis_points,
            10_000
        );
    }

    #[test]
    fn requires_auth_false_is_known_no_auth_and_auth_required_is_unknown() {
        let fragment = route_fragment(Method::Get, "/api/runs");
        let payload = route_payload(&fragment, Some(false));
        let task = route_task(&fragment, &payload);
        let base = route_fragment_pointer(&fragment);
        let verified = verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["responses", "200"]), "static"),
            ],
        );
        let report = derive_completeness(
            std::slice::from_ref(&task),
            std::slice::from_ref(&verified),
            &[],
            Some(&meta(&["python-ha"])),
        );

        // The adapter read an explicit `requires_auth = False` from source:
        // the no-auth statement exists, so this is known (not absent), but it
        // has no citation element or evidence grade of its own.
        let security = row(&report, &task.id, CAPABILITY_SECURITY);
        assert_eq!(security.status, CompletenessStatus::Known);
        assert_eq!(
            security.reason.as_deref(),
            Some("explicit no-auth (requires_auth=false)")
        );
        // GET has no request body: not applicable, never missing.
        assert_eq!(
            row(&report, &task.id, CAPABILITY_REQUEST_BODY).status,
            CompletenessStatus::NotApplicable
        );

        let payload = route_payload(&fragment, Some(true));
        let task = route_task(&fragment, &payload);
        let report = derive_completeness(
            std::slice::from_ref(&task),
            &[verified_route(
                &fragment,
                &[
                    (&base, "static"),
                    (&pointer(&base, &["responses", "200"]), "static"),
                ],
            )],
            &[],
            None,
        );
        assert_eq!(
            row(&report, &task.id, CAPABILITY_SECURITY).status,
            CompletenessStatus::Unknown
        );
    }

    #[test]
    fn dynamic_url_exclusion_is_unknown_and_test_code_is_skipped() {
        let dynamic = exclusion_task(Method::Get, "/dynamic", "dynamic_url");
        let unresolved = exclusion_task(Method::Get, "/mounted", "mounted_router_unresolved");
        let test_code = exclusion_task(Method::Get, "tests/api.rs", "test_code");
        let report = derive_completeness(
            &[dynamic, unresolved, test_code],
            &[],
            &[],
            Some(&meta(&["python-ha"])),
        );

        let dynamic_row = row(&report, "exclude:GET /dynamic", CAPABILITY_OPERATION);
        assert_eq!(dynamic_row.status, CompletenessStatus::Unknown);
        assert_eq!(dynamic_row.reason.as_deref(), Some("dynamic_url"));
        assert_eq!(dynamic_row.pointer.as_deref(), Some("/paths/GET ~1dynamic"));
        let mounted_row = row(&report, "exclude:GET /mounted", CAPABILITY_OPERATION);
        assert_eq!(mounted_row.status, CompletenessStatus::Unknown);
        assert_eq!(
            mounted_row.reason.as_deref(),
            Some("mounted_router_unresolved")
        );
        assert_eq!(
            report.by_capability[CAPABILITY_OPERATION].unknown, 2,
            "only the two unresolved operations count"
        );
        assert!(
            report
                .rows
                .iter()
                .all(|row| row.subject != "exclude:GET tests/api.rs")
        );
    }

    #[test]
    fn unreachable_schema_is_absent_and_dropped_schema_is_unknown() {
        let unreachable = schema_task(
            "Parked",
            TaskStatus::Excluded,
            Some(REASON_UNREACHABLE_SCHEMA),
            &[],
        );
        let dropped_fragment = schema_fragment("RunSummary", &["id", "seed"]);
        let dropped = schema_task("RunSummary", TaskStatus::Claimed, None, &["id", "seed"]);
        let base = schema_pointer("RunSummary");
        let verified = verified_schema(
            &dropped_fragment,
            &[
                (&base, "static"),
                (
                    &append_token(&append_token(&base, "properties"), "id"),
                    "static",
                ),
            ],
        );

        let report = derive_completeness(
            &[unreachable, dropped],
            &[verified],
            &[],
            Some(&meta(&["rust-axum"])),
        );

        let parked = row(&report, "schema:Parked", CAPABILITY_SCHEMA);
        assert_eq!(parked.status, CompletenessStatus::Absent);
        assert_eq!(
            row(&report, "schema:Parked", CAPABILITY_FIELDS).status,
            CompletenessStatus::Absent
        );
        assert_eq!(
            row(&report, "schema:Parked", CAPABILITY_REFERENCED_BY_ROUTES).status,
            CompletenessStatus::Absent
        );

        let fields = row(&report, "schema:RunSummary", CAPABILITY_FIELDS);
        assert_eq!(fields.status, CompletenessStatus::Unknown);
        assert!(
            fields
                .reason
                .as_deref()
                .is_some_and(|reason| reason.starts_with("dropped fields:")),
            "{fields:?}"
        );
        assert_eq!(report.totals.absent, 4);
        assert_eq!(report.by_capability[CAPABILITY_FIELDS].absent, 1);
        assert_eq!(report.by_capability[CAPABILITY_FIELDS].unknown, 1);
    }

    #[test]
    fn response_schema_treats_no_content_as_not_applicable() {
        let mut fragment = route_fragment(Method::Get, "/api/runs");
        fragment.responses = BTreeMap::from([("204".to_owned(), response_without_schema())]);
        let payload = route_payload(&fragment, None);
        let task = route_task(&fragment, &payload);
        let base = route_fragment_pointer(&fragment);
        let verified = verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["responses", "204"]), "static"),
            ],
        );
        let report = derive_completeness(
            std::slice::from_ref(&task),
            &[verified],
            &[],
            Some(&meta(&["rust-axum"])),
        );
        assert_eq!(
            row(&report, &task.id, CAPABILITY_RESPONSE_SCHEMA).status,
            CompletenessStatus::NotApplicable
        );
        assert_eq!(
            report.totals.not_applicable, 3,
            "no body schema, no request body for GET, no path params"
        );

        let mut fragment = route_fragment(Method::Get, "/api/runs");
        fragment.responses = BTreeMap::from([("200".to_owned(), response_without_schema())]);
        let payload = route_payload(&fragment, None);
        let task = route_task(&fragment, &payload);
        let base = route_fragment_pointer(&fragment);
        let verified = verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["responses", "200"]), "static"),
            ],
        );
        let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
        let response = row(&report, &task.id, CAPABILITY_RESPONSE_SCHEMA);
        assert_eq!(response.status, CompletenessStatus::Unknown);
        assert!(
            response
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("200")),
            "{response:?}"
        );
    }

    #[test]
    fn missing_field_metadata_is_unknown_not_absent() {
        let fragment = schema_fragment("RunSummary", &["id"]);
        let task = schema_task("RunSummary", TaskStatus::Done, None, &[]);
        let base = schema_pointer("RunSummary");
        let verified = verified_schema(
            &fragment,
            &[
                (&base, "static"),
                (
                    &append_token(&append_token(&base, "properties"), "id"),
                    "static",
                ),
            ],
        );
        let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
        let fields = row(&report, "schema:RunSummary", CAPABILITY_FIELDS);
        assert_eq!(fields.status, CompletenessStatus::Unknown);
        assert!(
            fields
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("field metadata missing: id")),
            "{fields:?}"
        );
    }

    #[test]
    fn probe_runs_classify_live_verification() {
        let fragment = route_fragment(Method::Get, "/api/runs");
        let payload = route_payload(&fragment, None);
        let task = route_task(&fragment, &payload);
        let base = route_fragment_pointer(&fragment);
        let verified = verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["responses", "200"]), "static"),
            ],
        );

        let no_probe = derive_completeness(
            std::slice::from_ref(&task),
            std::slice::from_ref(&verified),
            &[],
            None,
        );
        assert_eq!(
            row(&no_probe, &task.id, CAPABILITY_LIVE_VERIFICATION)
                .reason
                .as_deref(),
            Some("no probe run")
        );

        let probe = ProbeRun {
            id: Some(1),
            base_url: "http://127.0.0.1:8080".to_owned(),
            started_at: "2026-01-01T00:00:00Z".to_owned(),
            finished_at: Some("2026-01-01T00:00:01Z".to_owned()),
            summary_json: Some(
                r#"{"steps":[{"method":"GET","path_template":"/api/runs","status":200,"status_matched":true}]}"#
                    .to_owned(),
            ),
        };
        let probed = derive_completeness(
            std::slice::from_ref(&task),
            std::slice::from_ref(&verified),
            std::slice::from_ref(&probe),
            None,
        );
        assert_eq!(
            row(&probed, &task.id, CAPABILITY_LIVE_VERIFICATION).status,
            CompletenessStatus::Known
        );

        // A covering step that got a status but recorded an error (or no
        // matching status) is not evidence of live verification.
        let failed = ProbeRun {
            summary_json: Some(
                r#"{"steps":[{"method":"GET","path_template":"/api/runs","status":500,"status_matched":false,"error":{"kind":"unexpectedStatus"}}]}"#
                    .to_owned(),
            ),
            ..probe.clone()
        };
        let failed_report = derive_completeness(
            std::slice::from_ref(&task),
            std::slice::from_ref(&verified),
            std::slice::from_ref(&failed),
            None,
        );
        let live = row(&failed_report, &task.id, CAPABILITY_LIVE_VERIFICATION);
        assert_eq!(live.status, CompletenessStatus::Unknown);
        assert_eq!(live.reason.as_deref(), Some("probe step failed"));

        // A step with no received status is a failure too.
        let no_status = ProbeRun {
            summary_json: Some(
                r#"{"steps":[{"method":"GET","path_template":"/api/runs","status":null,"status_matched":false}]}"#
                    .to_owned(),
            ),
            ..probe.clone()
        };
        let no_status_report = derive_completeness(
            std::slice::from_ref(&task),
            std::slice::from_ref(&verified),
            std::slice::from_ref(&no_status),
            None,
        );
        assert_eq!(
            row(&no_status_report, &task.id, CAPABILITY_LIVE_VERIFICATION)
                .reason
                .as_deref(),
            Some("probe step failed")
        );

        let mut websocket = fragment.clone();
        websocket.transport = Transport::Websocket;
        let ws_task = route_task(&websocket, &route_payload(&websocket, None));
        let ws_base = route_fragment_pointer(&websocket);
        let ws_verified = verified_route(
            &websocket,
            &[
                (&ws_base, "static"),
                (&pointer(&ws_base, &["responses", "200"]), "static"),
            ],
        );
        let ws_report = derive_completeness(
            std::slice::from_ref(&ws_task),
            &[ws_verified],
            &[probe],
            Some(&meta(&["python-ha"])),
        );
        assert_eq!(
            row(&ws_report, &ws_task.id, CAPABILITY_LIVE_VERIFICATION).status,
            CompletenessStatus::NotApplicable
        );
    }

    #[test]
    fn parameterized_route_is_covered_by_probe_variable_placeholders() {
        let fragment = route_fragment(Method::Get, "/api/runs/{id}");
        let payload = route_payload(&fragment, None);
        let task = route_task(&fragment, &payload);
        let base = route_fragment_pointer(&fragment);
        let verified = verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["responses", "200"]), "static"),
            ],
        );

        // Probe plans address saved variables as `{{name}}`; the route uses
        // an OpenAPI `{name}` template. Both normalize to the same skeleton.
        let probe = ProbeRun {
            id: Some(1),
            base_url: "http://127.0.0.1:8080".to_owned(),
            started_at: "2026-01-01T00:00:00Z".to_owned(),
            finished_at: Some("2026-01-01T00:00:01Z".to_owned()),
            summary_json: Some(
                r#"{"steps":[{"method":"GET","path_template":"/api/runs/{{run_id}}","status":200,"status_matched":true}]}"#
                    .to_owned(),
            ),
        };
        let report = derive_completeness(
            std::slice::from_ref(&task),
            std::slice::from_ref(&verified),
            std::slice::from_ref(&probe),
            None,
        );
        let live = row(&report, &task.id, CAPABILITY_LIVE_VERIFICATION);
        assert_eq!(live.status, CompletenessStatus::Known, "{live:?}");

        // Not when the step fitted several routes.
        let mut ambiguous = probe.clone();
        ambiguous.summary_json = Some(
            r#"{"ambiguous_steps":["one"],"steps":[{"name":"one","method":"GET","path_template":"/api/runs/{{run_id}}","status":200,"status_matched":true}]}"#
                .to_owned(),
        );
        let report = derive_completeness(
            std::slice::from_ref(&task),
            std::slice::from_ref(&verified),
            &[ambiguous],
            None,
        );
        let live = row(&report, &task.id, CAPABILITY_LIVE_VERIFICATION);
        assert_eq!(live.status, CompletenessStatus::Unknown, "{live:?}");

        // The raw colon spelling of the same route matches too.
        let colon = route_fragment(Method::Get, "/api/runs/:id");
        let colon_task = route_task(&colon, &route_payload(&colon, None));
        let colon_base = route_fragment_pointer(&colon);
        let colon_verified = verified_route(
            &colon,
            &[
                (&colon_base, "static"),
                (&pointer(&colon_base, &["responses", "200"]), "static"),
            ],
        );
        let report = derive_completeness(
            std::slice::from_ref(&colon_task),
            &[colon_verified],
            std::slice::from_ref(&probe),
            None,
        );
        assert_eq!(
            row(&report, &colon_task.id, CAPABILITY_LIVE_VERIFICATION).status,
            CompletenessStatus::Known
        );
        assert_eq!(path_skeleton("/api/runs/{{run_id}}"), "/api/runs/{}");
        assert_eq!(path_skeleton("/api/runs/:id"), "/api/runs/{}");
        assert_eq!(path_skeleton("/api/runs/{id:\\d+}"), "/api/runs/{}");
        assert_eq!(path_skeleton("/api/runs"), "/api/runs");
    }

    #[test]
    fn pending_route_tasks_block_reachability() {
        let pending = Task::pending("route:GET /api/runs", TaskKind::Route, "GET /api/runs");
        let parked = schema_task("Maybe", TaskStatus::Pending, None, &[]);
        let report = derive_completeness(&[pending, parked], &[], &[], Some(&meta(&["rust-axum"])));
        let referenced = row(&report, "schema:Maybe", CAPABILITY_REFERENCED_BY_ROUTES);
        assert_eq!(referenced.status, CompletenessStatus::Unknown);
        assert_eq!(
            referenced.reason.as_deref(),
            Some("route tasks still pending")
        );
    }

    #[test]
    fn done_route_without_a_readable_fragment_blocks_reachability() {
        let fragment = route_fragment(Method::Get, "/api/runs");
        let task = route_task(&fragment, &route_payload(&fragment, None));
        let parked = schema_task("Unused", TaskStatus::Pending, None, &[]);

        // Done route task, but nothing was stored for it: it might reference
        // the schema, so absence from the reference set proves nothing.
        let report = derive_completeness(
            &[task.clone(), parked.clone()],
            &[],
            &[],
            Some(&meta(&["rust-axum"])),
        );
        let referenced = row(&report, "schema:Unused", CAPABILITY_REFERENCED_BY_ROUTES);
        assert_eq!(referenced.status, CompletenessStatus::Unknown);
        assert_eq!(
            referenced.reason.as_deref(),
            Some("route task done without a readable fragment")
        );

        // With the route fragment readable (and not referencing it), the
        // schema is positively unreferenced.
        let base = route_fragment_pointer(&fragment);
        let verified = verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["responses", "200"]), "static"),
            ],
        );
        let report = derive_completeness(
            &[task, parked],
            &[verified],
            &[],
            Some(&meta(&["rust-axum"])),
        );
        let referenced = row(&report, "schema:Unused", CAPABILITY_REFERENCED_BY_ROUTES);
        assert_eq!(referenced.status, CompletenessStatus::Absent);
        assert_eq!(referenced.reason.as_deref(), Some("no route references it"));
    }

    #[test]
    fn handler_seed_unknown_is_unknown_and_missing_handler_is_not_applicable() {
        let fragment = route_fragment(Method::Get, "/health");
        let mut payload = route_payload(&fragment, None);
        payload.schema_seed_unknown = Some(true);
        let task = route_task(&fragment, &payload);
        let report = derive_completeness(std::slice::from_ref(&task), &[], &[], None);
        assert_eq!(
            row(&report, &task.id, CAPABILITY_HANDLER_SCHEMA).status,
            CompletenessStatus::Unknown
        );

        let mut payload = route_payload(&fragment, None);
        payload.source_spans.handler_span = None;
        let task = route_task(&fragment, &payload);
        let report = derive_completeness(std::slice::from_ref(&task), &[], &[], None);
        assert_eq!(
            row(&report, &task.id, CAPABILITY_HANDLER_SCHEMA).status,
            CompletenessStatus::NotApplicable
        );
    }

    #[test]
    fn adapter_capability_is_not_applicable_without_an_adapter() {
        let fragment = route_fragment(Method::Get, "/health");
        let payload = route_payload(&fragment, None);
        let task = route_task(&fragment, &payload);

        let unsupported =
            derive_completeness(std::slice::from_ref(&task), &[], &[], Some(&meta(&[])));
        assert_eq!(
            row(&unsupported, WORKSPACE_SUBJECT, CAPABILITY_ADAPTER).status,
            CompletenessStatus::NotApplicable
        );

        let missing = derive_completeness(std::slice::from_ref(&task), &[], &[], None);
        assert_eq!(
            row(&missing, WORKSPACE_SUBJECT, CAPABILITY_ADAPTER).status,
            CompletenessStatus::Unknown
        );

        let known = derive_completeness(
            std::slice::from_ref(&task),
            &[],
            &[],
            Some(&meta(&["express"])),
        );
        assert_eq!(
            row(&known, WORKSPACE_SUBJECT, CAPABILITY_ADAPTER).status,
            CompletenessStatus::Known
        );
    }

    #[test]
    fn counts_are_consistent_and_derivation_is_deterministic() {
        let fragment = route_fragment(Method::Get, "/api/runs");
        let payload = route_payload(&fragment, Some(true));
        let task = route_task(&fragment, &payload);
        let base = route_fragment_pointer(&fragment);
        let verified = verified_route(&fragment, &[(&base, "cited")]);
        let dynamic = exclusion_task(Method::Get, "/dynamic", "dynamic_url");
        let parked = schema_task(
            "Parked",
            TaskStatus::Excluded,
            Some(REASON_UNREACHABLE_SCHEMA),
            &[],
        );

        let first = derive_completeness(
            &[task.clone(), dynamic.clone(), parked.clone()],
            &[verified],
            &[],
            Some(&meta(&["rust-axum"])),
        );
        let second = derive_completeness(
            &[task, dynamic, parked],
            &[],
            &[],
            Some(&meta(&["rust-axum"])),
        );
        assert_ne!(first, second, "stored fragments must change the answer");

        let again = derive_completeness(
            &[
                route_task(&fragment, &route_payload(&fragment, Some(true))),
                exclusion_task(Method::Get, "/dynamic", "dynamic_url"),
                schema_task(
                    "Parked",
                    TaskStatus::Excluded,
                    Some(REASON_UNREACHABLE_SCHEMA),
                    &[],
                ),
            ],
            &[verified_route(
                &fragment,
                &[(&route_fragment_pointer(&fragment), "cited")],
            )],
            &[],
            Some(&meta(&["rust-axum"])),
        );
        assert_eq!(first, again);

        assert_eq!(
            report_by_status_sum(&first),
            first.rows.len(),
            "by_status must cover every row"
        );
        assert_eq!(
            first.totals.known + first.totals.unknown,
            first.totals.denominator
        );
        assert_eq!(
            first.totals.documented_basis_points,
            crate::app::Rate::from_counts(first.totals.known, first.totals.denominator)
                .basis_points
        );
        let summed_known: usize = first.by_capability.values().map(|tally| tally.known).sum();
        let summed_absent: usize = first.by_capability.values().map(|tally| tally.absent).sum();
        let summed_unknown: usize = first
            .by_capability
            .values()
            .map(|tally| tally.unknown)
            .sum();
        let summed_not_applicable: usize = first
            .by_capability
            .values()
            .map(|tally| tally.not_applicable)
            .sum();
        assert_eq!(summed_known, first.totals.known);
        assert_eq!(summed_absent, first.totals.absent);
        assert_eq!(summed_unknown, first.totals.unknown);
        assert_eq!(summed_not_applicable, first.totals.not_applicable);
        // Every capability tally is internally consistent too.
        for tally in first.by_capability.values() {
            assert_eq!(tally.denominator, tally.known + tally.unknown);
            assert_eq!(
                tally.documented_basis_points,
                crate::app::Rate::from_counts(tally.known, tally.denominator).basis_points
            );
        }
    }

    fn report_by_status_sum(report: &CompletenessReport) -> usize {
        report.by_status.values().sum()
    }

    #[test]
    fn json_roundtrips_and_status_aliases_parse() {
        let fragment = route_fragment(Method::Get, "/api/runs");
        let payload = route_payload(&fragment, Some(false));
        let task = route_task(&fragment, &payload);
        let report = derive_completeness(
            std::slice::from_ref(&task),
            &[],
            &[],
            Some(&meta(&["rust-axum"])),
        );

        let json = serde_json::to_string(&report).expect("serialize completeness");
        let parsed: CompletenessReport = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, report);

        assert_eq!(
            serde_json::from_str::<CompletenessStatus>("\"known\"").expect("known"),
            CompletenessStatus::Known
        );
        assert_eq!(
            serde_json::from_str::<CompletenessStatus>("\"documented\"").expect("alias"),
            CompletenessStatus::Known
        );
        assert_eq!(
            serde_json::from_str::<CompletenessStatus>("\"not_applicable\"").expect("n/a"),
            CompletenessStatus::NotApplicable
        );

        // An older payload without the new field deserializes as the default.
        #[derive(Deserialize)]
        struct Holder {
            #[serde(default)]
            completeness: CompletenessReport,
        }
        let holder: Holder = serde_json::from_str("{}").expect("default completeness");
        assert_eq!(holder.completeness, CompletenessReport::default());

        // The status histogram is seeded with all four statuses, and a
        // present-but-partial tally still defaults its count fields.
        assert_eq!(CompletenessReport::default().by_status.len(), 4);
        assert_eq!(holder.completeness.by_status.len(), 4);
        let tally: CompletenessTally =
            serde_json::from_str(r#"{"known":1}"#).expect("partial tally");
        assert_eq!(tally.known, 1);
        assert_eq!(tally.unknown, 0);
        assert_eq!(tally.denominator, 0);
        let row: CompletenessRow = serde_json::from_str(
            r#"{"subject":"route:GET /x","capability":"operation","status":"unknown"}"#,
        )
        .expect("minimal row");
        assert_eq!(row.reason, None);
        assert_eq!(row.pointer, None);
    }

    #[test]
    fn weakest_grade_follows_evidence_order() {
        // Inferred is the merge identity: the weakest grade.
        assert_eq!(weakest_grade(&["static", "inferred"]), Some("inferred"));
        assert_eq!(weakest_grade(&["observed:2", "static"]), Some("static"));
        assert_eq!(weakest_grade(&["observed:2", "cited"]), Some("cited"));
        assert_eq!(weakest_grade(&["observed:2"]), Some("observed:2"));
        assert_eq!(weakest_grade(&[]), None);

        // A mixed-grade parameter set is tallied under its weakest grade.
        let mut fragment = route_fragment(Method::Get, "/api/runs/{id}/{trace}");
        fragment.parameters = vec![
            ParameterDraft {
                constraints: crate::core::fragment::Constraints::default(),
                name: "id".to_owned(),
                location: ParameterLocation::Path,
                required: true,
                schema_type: SchemaType::String,
                format: None,
                pattern: None,
                citation: citation(4),
                description: None,
            },
            ParameterDraft {
                constraints: crate::core::fragment::Constraints::default(),
                name: "trace".to_owned(),
                location: ParameterLocation::Path,
                required: true,
                schema_type: SchemaType::String,
                format: None,
                pattern: None,
                citation: citation(5),
                description: None,
            },
        ];
        let payload = route_payload(&fragment, None);
        let task = route_task(&fragment, &payload);
        let base = route_fragment_pointer(&fragment);
        let verified = verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["parameters", "0"]), "static"),
                (&pointer(&base, &["parameters", "1"]), "inferred"),
                (&pointer(&base, &["responses", "200"]), "static"),
            ],
        );
        let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
        let parameters = &report.by_capability[CAPABILITY_PATH_PARAMETERS];
        assert_eq!(parameters.known, 1);
        assert_eq!(parameters.by_grade.get("inferred"), Some(&1));
        assert_eq!(parameters.by_grade.get("static"), None);
    }

    #[test]
    fn route_service_exclusion_does_not_block_schema_reachability() {
        // A served file/asset service is positively not an API operation.
        let service = exclusion_task(Method::Get, "/operator", "route_service");
        let service_row = {
            let report = derive_completeness(
                std::slice::from_ref(&service),
                &[],
                &[],
                Some(&meta(&["rust-axum"])),
            );
            row(&report, "exclude:GET /operator", CAPABILITY_OPERATION).clone()
        };
        assert_eq!(service_row.status, CompletenessStatus::NotApplicable);
        assert_eq!(
            service_row.reason.as_deref(),
            Some("non-API route (route_service)")
        );

        let parked = schema_task("Unused", TaskStatus::Pending, None, &[]);
        let with_service = derive_completeness(
            &[service, parked.clone()],
            &[],
            &[],
            Some(&meta(&["rust-axum"])),
        );
        assert_eq!(
            row(
                &with_service,
                "schema:Unused",
                CAPABILITY_REFERENCED_BY_ROUTES
            )
            .status,
            CompletenessStatus::Absent,
            "route_service exclusions are non-blocking"
        );

        let unresolved = exclusion_task(Method::Get, "/mounted", "mounted_router_unresolved");
        let with_unresolved =
            derive_completeness(&[unresolved, parked], &[], &[], Some(&meta(&["express"])));
        let referenced = row(
            &with_unresolved,
            "schema:Unused",
            CAPABILITY_REFERENCED_BY_ROUTES,
        );
        assert_eq!(referenced.status, CompletenessStatus::Unknown);
        assert_eq!(
            referenced.reason.as_deref(),
            Some("unresolved route exclusion")
        );
    }

    #[test]
    fn exclusion_rows_deduplicate_against_route_tasks() {
        let fragment = route_fragment(Method::Get, "/api/runs");
        let payload = route_payload(&fragment, None);
        let task = route_task(&fragment, &payload);
        let duplicate = exclusion_task(Method::Get, "/api/runs", "route_service");
        let report = derive_completeness(&[task, duplicate], &[], &[], Some(&meta(&["rust-axum"])));
        assert!(
            report
                .rows
                .iter()
                .all(|row| row.subject != "exclude:GET /api/runs"),
            "one row per route identity: {:?}",
            report.rows
        );
    }

    #[test]
    fn route_without_verified_fragment_reports_every_capability() {
        let fragment = route_fragment(Method::Get, "/api/runs");
        let payload = route_payload(&fragment, None);
        let task = route_task(&fragment, &payload);
        let report = derive_completeness(std::slice::from_ref(&task), &[], &[], None);

        for capability in [
            CAPABILITY_OPERATION,
            CAPABILITY_SECURITY,
            CAPABILITY_REQUEST_BODY,
            CAPABILITY_PATH_PARAMETERS,
            CAPABILITY_RESPONSE_SCHEMA,
            CAPABILITY_HANDLER_SCHEMA,
            CAPABILITY_LIVE_VERIFICATION,
        ] {
            assert!(
                report
                    .rows
                    .iter()
                    .any(|row| row.subject == task.id && row.capability == capability),
                "missing {capability}: {:?}",
                report.rows
            );
        }
        assert_eq!(
            row(&report, &task.id, CAPABILITY_REQUEST_BODY).status,
            CompletenessStatus::NotApplicable,
            "GET has no request body even without a fragment"
        );
        assert_eq!(
            row(&report, &task.id, CAPABILITY_PATH_PARAMETERS).status,
            CompletenessStatus::NotApplicable,
            "no path parameters"
        );
        assert_eq!(
            row(&report, &task.id, CAPABILITY_SECURITY)
                .reason
                .as_deref(),
            Some("no verified fragment")
        );
        // Same element pointer convention as a readable fragment: the
        // operation base plus `/security`, not the bare operation.
        assert_eq!(
            row(&report, &task.id, CAPABILITY_SECURITY)
                .pointer
                .as_deref(),
            Some("/paths/GET ~1api~1runs/security")
        );
        assert_eq!(
            report.by_capability[CAPABILITY_RESPONSE_SCHEMA].unknown, 1,
            "missing work stays in the denominator as unknown"
        );
    }

    #[test]
    fn static_fallback_rows_use_the_x_static_fallback_pointer() {
        let mut fragment = route_fragment(Method::Get, "/*");
        fragment.transport = Transport::StaticFallback;
        let payload = route_payload(&fragment, None);
        let task = route_task(&fragment, &payload);
        let report = derive_completeness(std::slice::from_ref(&task), &[], &[], None);

        let handler = row(&report, &task.id, CAPABILITY_HANDLER_SCHEMA);
        assert_eq!(handler.pointer.as_deref(), Some("/x-static-fallback"));
        assert_eq!(
            row(&report, &task.id, CAPABILITY_OPERATION)
                .pointer
                .as_deref(),
            Some("/x-static-fallback")
        );
        assert_eq!(
            row(&report, &task.id, CAPABILITY_LIVE_VERIFICATION).status,
            CompletenessStatus::NotApplicable,
            "static fallback is not probed as HTTP"
        );
    }

    #[test]
    fn dropped_inline_children_make_request_body_and_response_unknown() {
        let mut fragment = route_fragment(Method::Post, "/api/runs");
        fragment.request_body = Some(RequestBodyDraft {
            content_type: "application/json".to_owned(),
            required: false,
            schema_ref: None,
            properties: BTreeMap::from([(
                "seed".to_owned(),
                PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::Integer,
                    format: None,
                    schema_ref: None,
                    required: true,
                    citation: citation(6),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            )]),
            citation: citation(5),
            description: None,
        });
        fragment.responses = BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::from([(
                    "id".to_owned(),
                    PropertyDraft {
                        constraints: crate::core::fragment::Constraints::default(),
                        pattern: None,
                        nullable: false,
                        schema_type: SchemaType::String,
                        format: None,
                        schema_ref: None,
                        required: true,
                        citation: citation(7),
                        description: None,
                        properties: BTreeMap::new(),
                        items: None,
                    },
                )]),
                headers: BTreeMap::new(),
                citation: citation(10),
                description: None,
            },
        )]);
        let payload = route_payload(&fragment, None);
        let task = route_task(&fragment, &payload);
        let base = route_fragment_pointer(&fragment);

        // Parent elements kept, inline children dropped.
        let verified = verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["requestBody"]), "static"),
                (&pointer(&base, &["responses", "200"]), "static"),
            ],
        );
        let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
        let request = row(&report, &task.id, CAPABILITY_REQUEST_BODY);
        assert_eq!(request.status, CompletenessStatus::Unknown);
        assert!(
            request
                .reason
                .as_deref()
                .is_some_and(|reason| reason.starts_with("dropped inline fields:")),
            "{request:?}"
        );
        let response = row(&report, &task.id, CAPABILITY_RESPONSE_SCHEMA);
        assert_eq!(response.status, CompletenessStatus::Unknown);
        assert!(
            response
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("200 dropped inline fields")),
            "{response:?}"
        );

        // With the children kept both capabilities are known.
        let verified = verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["requestBody"]), "static"),
                (
                    &pointer(&base, &["requestBody", "properties", "seed"]),
                    "static",
                ),
                (&pointer(&base, &["responses", "200"]), "static"),
                (
                    &pointer(&base, &["responses", "200", "properties", "id"]),
                    "static",
                ),
            ],
        );
        let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
        assert_eq!(
            row(&report, &task.id, CAPABILITY_REQUEST_BODY).status,
            CompletenessStatus::Known
        );
        assert_eq!(
            row(&report, &task.id, CAPABILITY_RESPONSE_SCHEMA).status,
            CompletenessStatus::Known
        );
    }

    #[test]
    fn dropped_items_and_headers_make_their_parents_unknown() {
        let mut fragment = route_fragment(Method::Post, "/api/runs");
        fragment.request_body = Some(RequestBodyDraft {
            content_type: "application/json".to_owned(),
            required: false,
            schema_ref: None,
            properties: BTreeMap::from([(
                "tags".to_owned(),
                PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::Array,
                    format: None,
                    schema_ref: None,
                    required: false,
                    citation: citation(6),
                    description: None,
                    properties: BTreeMap::new(),
                    items: Some(Box::new(PropertyDraft {
                        constraints: crate::core::fragment::Constraints::default(),
                        pattern: None,
                        nullable: false,
                        schema_type: SchemaType::String,
                        format: None,
                        schema_ref: None,
                        required: false,
                        citation: citation(7),
                        description: None,
                        properties: BTreeMap::new(),
                        items: None,
                    })),
                },
            )]),
            citation: citation(5),
            description: None,
        });
        fragment.responses = BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::from([(
                    "id".to_owned(),
                    PropertyDraft {
                        constraints: crate::core::fragment::Constraints::default(),
                        pattern: None,
                        nullable: false,
                        schema_type: SchemaType::String,
                        format: None,
                        schema_ref: None,
                        required: true,
                        citation: citation(9),
                        description: None,
                        properties: BTreeMap::new(),
                        items: None,
                    },
                )]),
                headers: BTreeMap::from([(
                    "X-Rate-Limit".to_owned(),
                    PropertyDraft {
                        constraints: crate::core::fragment::Constraints::default(),
                        pattern: None,
                        nullable: false,
                        schema_type: SchemaType::Integer,
                        format: None,
                        schema_ref: None,
                        required: false,
                        citation: citation(8),
                        description: None,
                        properties: BTreeMap::new(),
                        items: None,
                    },
                )]),
                citation: citation(10),
                description: None,
            },
        )]);
        let payload = route_payload(&fragment, None);
        let task = route_task(&fragment, &payload);
        let base = route_fragment_pointer(&fragment);

        // Parents and the array property kept, the items schema and the
        // response header dropped.
        let verified = verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["requestBody"]), "static"),
                (
                    &pointer(&base, &["requestBody", "properties", "tags"]),
                    "static",
                ),
                (&pointer(&base, &["responses", "200"]), "static"),
                (
                    &pointer(&base, &["responses", "200", "properties", "id"]),
                    "static",
                ),
            ],
        );
        let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
        let request = row(&report, &task.id, CAPABILITY_REQUEST_BODY);
        assert_eq!(request.status, CompletenessStatus::Unknown);
        assert!(
            request
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("tags/items")),
            "{request:?}"
        );
        let response = row(&report, &task.id, CAPABILITY_RESPONSE_SCHEMA);
        assert_eq!(response.status, CompletenessStatus::Unknown);
        assert!(
            response
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("headers/X-Rate-Limit")),
            "{response:?}"
        );

        // Keeping items and the header resolves both.
        let verified = verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["requestBody"]), "static"),
                (
                    &pointer(&base, &["requestBody", "properties", "tags"]),
                    "static",
                ),
                (
                    &pointer(&base, &["requestBody", "properties", "tags", "items"]),
                    "static",
                ),
                (&pointer(&base, &["responses", "200"]), "static"),
                (
                    &pointer(&base, &["responses", "200", "properties", "id"]),
                    "static",
                ),
                (
                    &pointer(&base, &["responses", "200", "headers", "X-Rate-Limit"]),
                    "static",
                ),
            ],
        );
        let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
        assert_eq!(
            row(&report, &task.id, CAPABILITY_REQUEST_BODY).status,
            CompletenessStatus::Known
        );
        assert_eq!(
            row(&report, &task.id, CAPABILITY_RESPONSE_SCHEMA).status,
            CompletenessStatus::Known
        );
    }
}
