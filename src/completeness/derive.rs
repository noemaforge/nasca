use std::collections::{BTreeMap, HashSet};

use crate::adapters::route_key;
use crate::app::{FragmentEvidence, RouteTaskPayload, SchemaTaskPayload, TaskPayload};
use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::{DraftFragment, RouteFragment, SchemaFragment};
use crate::io::pointer::{STATIC_FALLBACK_PATH, route_pointer, static_fallback_pointer};
use crate::io::store::{Meta, ProbeRun, Task, TaskKind, TaskStatus, VerifiedFragment};

use super::probe::{ProbeIndex, RowSet};
use super::routes::classify_route;
use super::schemas::{
    classify_adapter, classify_exclusion, classify_schema, referenced_schema_names,
};
use super::types::CompletenessReport;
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
pub(super) fn exclusion_blocks_reachability(reason: &str) -> bool {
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
pub(super) enum RouteReachability {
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
    pub(super) fn is_complete(self) -> bool {
        matches!(self, Self::Complete)
    }

    /// Why reachability cannot be concluded (`""` when complete).
    pub(super) fn block_reason(self) -> &'static str {
        match self {
            Self::Complete => "",
            Self::Pending => "route tasks still pending",
            Self::UnreadableFragment => "route task done without a readable fragment",
            Self::UnresolvedExclusion => "unresolved route exclusion",
        }
    }
}

pub(super) fn route_reachability(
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
pub(super) enum StoredFragment {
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

pub(super) fn route_payload(payload: Option<&TaskPayload>) -> Option<&RouteTaskPayload> {
    match payload {
        Some(TaskPayload::Route(route)) => Some(route),
        _ => None,
    }
}

pub(super) fn schema_payload(payload: Option<&TaskPayload>) -> Option<&SchemaTaskPayload> {
    match payload {
        Some(TaskPayload::Schema(schema)) => Some(schema),
        _ => None,
    }
}

pub(super) fn requeue_reason(payload: Option<&TaskPayload>) -> Option<&str> {
    match payload {
        Some(TaskPayload::Requeue(requeue)) => Some(requeue.reason.as_str()),
        _ => None,
    }
}

/// Route identity from the payload, falling back to the task row columns.
pub(super) fn route_identity(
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
pub(super) fn route_identity_pointer(transport: Transport, method: &str, path: &str) -> String {
    if transport == Transport::StaticFallback && path == STATIC_FALLBACK_PATH {
        static_fallback_pointer()
    } else {
        route_pointer(method, path)
    }
}
