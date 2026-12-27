//! Self-contained HTML evidence explorer for `nasca report --html` (issue #116).
//!
//! The explorer is one offline HTML file: no external stylesheets, scripts,
//! fonts, or network requests. Static report sections are rendered
//! server-side, the interactive data is embedded as JSON in a
//! `<script type="application/json">` element (escaped so no stored string can
//! close the tag), and inline vanilla JavaScript only filters, sorts, and fills
//! the per-element detail panel.
//!
//! Everything is derived from stored workspace state: the workspace
//! [`Report`], `tasks` rows, verified fragments and their kept-element
//! evidence, the append-only `drops` log, and `probe_runs`. Source files are
//! never read, and the explorer is built in one pass over the stored rows with
//! indexes grouped by task and canonical id (no per-task re-derivation), so
//! cost grows with the workspace size rather than its square.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::app::{
    FragmentEvidence, KeptElementRecord, REASON_REMOVED_SINCE, Report, RequeuePayload, TaskPayload,
};
use crate::core::dependency::Dependency;
use crate::core::fragment::{Citation, DraftFragment, PropertyDraft, RouteFragment};
use crate::explain::{ObservedRun, RequeueExplanation};
use crate::io::pointer::{
    append_token, flatten_fragment, is_static_fallback_route, route_pointer, schema_pointer,
    static_fallback_pointer,
};
use crate::io::store::{DropRecord, Meta, ProbeRun, Task, TaskKind, VerifiedFragment};

mod html;

pub use html::render_html;

/// One workspace-level summary embedded in the explorer.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    /// Git commit pinned by the workspace (`meta.git_commit`), empty when not
    /// recorded.
    pub git_commit: String,
    /// Adapter ids used for discovery, in stored order.
    pub adapters: Vec<String>,
}

impl WorkspaceSummary {
    fn from_meta(meta: Option<&Meta>) -> Self {
        let adapters = meta
            .map(|meta| {
                serde_json::from_str::<Vec<String>>(&meta.adapters_json)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|adapter| !adapter.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        Self {
            git_commit: meta.map(|meta| meta.git_commit.clone()).unwrap_or_default(),
            adapters,
        }
    }
}

/// One row in the evidence table: a kept element or a dropped element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRow {
    /// Stable row id (`r0`, `r1`, ...) in deterministic table order.
    pub id: String,
    /// `kept` or `dropped`.
    pub source: String,
    /// Owning task id (`route:...`, `schema:...`, `exclude:...`).
    pub task_id: String,
    /// Task kind (`route`, `schema`, `requeue`), or the fragment kind when the
    /// task row is gone.
    pub task_kind: String,
    /// Canonical target key (`METHOD /path` or schema name).
    pub target_key: String,
    /// Canonical RFC 6901 pointer of the element.
    pub pointer: String,
    /// Element kind (`operation`, `param`, `requestField`, ...).
    pub element_kind: String,
    /// Exact evidence grade (`static`, `cited`, `inferred`, `observed:n`) or
    /// `dropped` for a rejected element.
    pub grade: String,
    /// Filtering family: `static`, `cited`, `inferred`, `observed`, `dropped`,
    /// or `unknown` for an unrecognized stored grade.
    pub grade_family: String,
    /// Which stage set the grade: `adapter`, `draft`, `probe`, `inferred`, or
    /// `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// Owning task status, or `dropped` for a rejected element.
    pub status: String,
    /// Citation-gate drop reason, for dropped rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_reason: Option<String>,
    /// Cited file, when the element carries a citation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// First cited line, when the element carries a citation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    /// Last cited line, when the element carries a citation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    /// Exact cited source text, when the element carries a citation. Rendered
    /// as text in the detail panel, never as markup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    /// Fragment verification against the workspace pin (`fresh`, `stale`,
    /// `unknown`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<String>,
    /// Declared dependencies beyond the citation (issue #103).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<Dependency>,
    /// Dependency derivation status (`known`/`unknown`), when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_status: Option<String>,
    /// Probe runs that observed this element, for `observed` grades.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observed_runs: Vec<ObservedRun>,
}

/// Counts backing the filter controls.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExplorerFacets {
    /// Rows per grade family.
    pub grades: BTreeMap<String, usize>,
    /// Rows per element kind.
    pub kinds: BTreeMap<String, usize>,
    /// Rows per owning task id.
    pub tasks: BTreeMap<String, usize>,
    /// Rows per status (`done`, `claimed`, ..., `dropped`).
    pub statuses: BTreeMap<String, usize>,
}

impl ExplorerFacets {
    fn from_rows(rows: &[EvidenceRow]) -> Self {
        let mut facets = Self::default();
        for row in rows {
            *facets.grades.entry(row.grade_family.clone()).or_default() += 1;
            *facets.kinds.entry(row.element_kind.clone()).or_default() += 1;
            *facets.tasks.entry(row.task_id.clone()).or_default() += 1;
            *facets.statuses.entry(row.status.clone()).or_default() += 1;
        }
        facets
    }
}

/// One `$ref` edge from a route element to a component schema.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RefEdge {
    /// Source pointer (a request body or response element).
    pub from: String,
    /// Target pointer (`/components/schemas/{name}`).
    pub to: String,
    /// Human label for the edge (`request body`, `response 200`, ...).
    pub label: String,
}

/// One task in the endpoint tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskNode {
    /// Task id.
    pub id: String,
    /// Task kind (`route`, `schema`, `requeue`).
    pub kind: String,
    /// Canonical target key.
    pub target_key: String,
    /// Lifecycle status.
    pub status: String,
    /// Route transport, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// Discovery source, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_source: Option<String>,
    /// Exclusion reason, or requeue reason, when the payload carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Active claim id, when claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_id: Option<String>,
    /// Claim timestamp, when claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<String>,
    /// Lease TTL recorded on the task (seconds).
    pub lease_secs: i64,
    /// `claimed_at + lease_secs`, when both are known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<String>,
    /// Kept elements recorded for this task.
    pub kept: usize,
    /// Dropped elements recorded for this task.
    pub dropped: usize,
    /// Kept elements by grade family.
    pub grades: BTreeMap<String, usize>,
}

/// Everything the HTML explorer embeds and renders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplorerData {
    /// Nasca version that produced the file.
    pub nasca_version: String,
    /// Workspace identity (git pin and adapters).
    pub workspace: WorkspaceSummary,
    /// The workspace scorecard, embedded whole so the detail panel can look
    /// up findings, completeness rows, and probe runs without another source.
    pub summary: Report,
    /// Evidence table rows in deterministic order.
    pub rows: Vec<EvidenceRow>,
    /// Filter facet counts derived from `rows`.
    pub facets: ExplorerFacets,
    /// `$ref` edges extracted from verified route fragments.
    pub refs: Vec<RefEdge>,
    /// Endpoint tree nodes, one per stored task.
    pub tasks: Vec<TaskNode>,
    /// Requeue provenance (reason, finding, canonical task, chain) in task
    /// order.
    pub requeues: Vec<RequeueExplanation>,
    /// Free-text descriptions keyed by canonical pointer (untrusted strings;
    /// escaped on embed and rendered with `textContent`).
    pub descriptions: BTreeMap<String, String>,
}

/// Build the explorer data from stored workspace rows and the workspace
/// report.
///
/// Deterministic for identical inputs: rows, refs, tasks, requeues,
/// descriptions, and facet counts keep sorted or stored order and no
/// wall-clock value is added. `report` is embedded whole for the summary
/// sections and the detail panel's findings/completeness lookups.
#[must_use]
pub fn build(
    report: &Report,
    tasks: &[Task],
    drops: &[DropRecord],
    fragments: &[VerifiedFragment],
    probe_runs: &[ProbeRun],
    meta: Option<&Meta>,
) -> ExplorerData {
    let tasks_by_id: BTreeMap<&str, &Task> =
        tasks.iter().map(|task| (task.id.as_str(), task)).collect();
    let pin = meta.map(|meta| meta.git_commit.as_str()).unwrap_or("");
    let descriptions = collect_descriptions(fragments);
    let refs = collect_refs(fragments);
    let schema_routes = schema_route_identities(fragments);

    let mut rows = Vec::new();
    for fragment in fragments {
        let Ok(evidence) = serde_json::from_str::<FragmentEvidence>(&fragment.evidence_json) else {
            continue;
        };
        let task = tasks_by_id.get(evidence.task_id.as_str()).copied();
        let identities =
            route_identities(evidence.task_id.as_str(), &tasks_by_id, &schema_routes, 0);
        for kept in &evidence.kept {
            rows.push(kept_row(
                &evidence,
                kept,
                task,
                &fragment.verified_commit,
                pin,
                probe_runs,
                &identities,
            ));
        }
    }
    for drop in drops {
        if drop.drop_reason == REASON_REMOVED_SINCE {
            continue;
        }
        rows.push(drop_row(
            drop,
            tasks_by_id.get(drop.task_id.as_str()).copied(),
        ));
    }
    rows.sort_by(|left, right| {
        left.task_id
            .cmp(&right.task_id)
            .then_with(|| left.pointer.cmp(&right.pointer))
            .then_with(|| left.source.cmp(&right.source))
            .then_with(|| left.drop_reason.cmp(&right.drop_reason))
    });
    for (index, row) in rows.iter_mut().enumerate() {
        row.id = format!("r{index}");
    }

    let facets = ExplorerFacets::from_rows(&rows);
    let task_nodes = collect_task_nodes(tasks, &rows);
    let requeues = collect_requeues(tasks);

    ExplorerData {
        nasca_version: env!("CARGO_PKG_VERSION").to_owned(),
        workspace: WorkspaceSummary::from_meta(meta),
        summary: report.clone(),
        rows,
        facets,
        refs,
        tasks: task_nodes,
        requeues,
        descriptions,
    }
}

fn kept_row(
    evidence: &FragmentEvidence,
    kept: &KeptElementRecord,
    task: Option<&Task>,
    verified_commit: &str,
    pin: &str,
    probe_runs: &[ProbeRun],
    identities: &[(String, String)],
) -> EvidenceRow {
    let target_key = task
        .map(|task| task.target_key.clone())
        .unwrap_or_else(|| evidence.target_key.clone());
    let task_kind = task
        .map(|task| task.kind.as_str().to_owned())
        .unwrap_or_else(|| evidence.kind.clone());
    let observed_runs = if is_observed(&kept.evidence) {
        crate::explain::matching_probe_runs(probe_runs, identities)
    } else {
        Vec::new()
    };
    EvidenceRow {
        id: String::new(),
        source: "kept".to_owned(),
        task_id: evidence.task_id.clone(),
        task_kind,
        target_key,
        pointer: kept.pointer.clone(),
        element_kind: kept.element_kind.clone(),
        grade: kept.evidence.clone(),
        grade_family: grade_family(&kept.evidence).to_owned(),
        stage: Some(source_stage(&kept.evidence).to_owned()),
        status: task
            .map(|task| task.status.as_str().to_owned())
            .unwrap_or_else(|| "unknown".to_owned()),
        drop_reason: None,
        file: kept.citation.as_ref().map(|citation| citation.file.clone()),
        start_line: kept.citation.as_ref().map(|citation| citation.start_line),
        end_line: kept.citation.as_ref().map(|citation| citation.end_line),
        snippet: kept
            .citation
            .as_ref()
            .map(|citation| citation.snippet.clone()),
        verification: Some(verification_state(verified_commit, pin).to_owned()),
        depends_on: kept.depends_on.clone(),
        dependency_status: Some(kept.dependency_state().as_str().to_owned()),
        observed_runs,
    }
}

fn drop_row(drop: &DropRecord, task: Option<&Task>) -> EvidenceRow {
    let citation = serde_json::from_str::<Option<Citation>>(&drop.citation_json)
        .ok()
        .flatten();
    EvidenceRow {
        id: String::new(),
        source: "dropped".to_owned(),
        task_id: drop.task_id.clone(),
        task_kind: task
            .map(|task| task.kind.as_str().to_owned())
            .unwrap_or_else(|| "unknown".to_owned()),
        target_key: task.map(|task| task.target_key.clone()).unwrap_or_default(),
        pointer: drop.pointer.clone(),
        element_kind: drop.element_kind.clone(),
        grade: "dropped".to_owned(),
        grade_family: "dropped".to_owned(),
        stage: None,
        status: "dropped".to_owned(),
        drop_reason: Some(drop.drop_reason.clone()),
        file: citation.as_ref().map(|citation| citation.file.clone()),
        start_line: citation.as_ref().map(|citation| citation.start_line),
        end_line: citation.as_ref().map(|citation| citation.end_line),
        snippet: citation.map(|citation| citation.snippet),
        verification: None,
        depends_on: Vec::new(),
        dependency_status: None,
        observed_runs: Vec::new(),
    }
}

/// Grade family of an exact evidence grade spelling.
fn grade_family(grade: &str) -> &'static str {
    match grade {
        "static" => "static",
        "cited" => "cited",
        "inferred" => "inferred",
        other if other.starts_with("observed:") => "observed",
        _ => "unknown",
    }
}

/// Whether a grade spelling is an `observed:n` grade (same rule as
/// [`grade_family`] and `nasca explain`).
fn is_observed(grade: &str) -> bool {
    grade_family(grade) == "observed"
}

/// Which stage set the grade, mirroring `nasca explain`.
fn source_stage(grade: &str) -> &'static str {
    match grade {
        "static" => "adapter",
        "cited" => "draft",
        "inferred" => "inferred",
        other if other.starts_with("observed:") => "probe",
        _ => "unknown",
    }
}

/// Verification state of a fragment against the workspace pin, mirroring
/// `nasca explain`.
fn verification_state(verified_commit: &str, pin: &str) -> &'static str {
    if verified_commit.is_empty() || pin.is_empty() {
        "unknown"
    } else if verified_commit == pin {
        "fresh"
    } else {
        "stale"
    }
}

/// Route identities (`METHOD`, path) a task's elements can be attributed to,
/// mirroring `nasca explain`: route tasks use their target key, schema tasks
/// use every stored route fragment that references the schema by `$ref`,
/// and requeue tasks follow their canonical task id.
fn route_identities(
    task_id: &str,
    tasks_by_id: &BTreeMap<&str, &Task>,
    schema_routes: &BTreeMap<String, Vec<(String, String)>>,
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
        TaskKind::Schema => schema_routes
            .get(&schema_pointer(&task.target_key))
            .cloned()
            .unwrap_or_default(),
        TaskKind::Requeue => requeue_payload(task).map_or_else(Vec::new, |payload| {
            payload
                .canonical_task_id
                .as_deref()
                .map_or_else(Vec::new, |canonical| {
                    route_identities(canonical, tasks_by_id, schema_routes, depth + 1)
                })
        }),
    }
}

/// Deterministic task node list with per-task row counts.
fn collect_task_nodes(tasks: &[Task], rows: &[EvidenceRow]) -> Vec<TaskNode> {
    let mut nodes: Vec<TaskNode> = tasks
        .iter()
        .map(|task| TaskNode {
            id: task.id.clone(),
            kind: task.kind.as_str().to_owned(),
            target_key: task.target_key.clone(),
            status: task.status.as_str().to_owned(),
            transport: task.transport.clone(),
            discovery_source: task.discovery_source.clone(),
            reason: task_payload(&task.payload_json).and_then(|payload| payload_reason(&payload)),
            claim_id: task.claim_id.clone(),
            claimed_at: task.claimed_at.clone(),
            lease_secs: task.lease_secs,
            lease_expires_at: task.claimed_at.as_deref().and_then(|claimed| {
                crate::io::store::timestamp_plus_secs(claimed, task.lease_secs)
            }),
            kept: 0,
            dropped: 0,
            grades: BTreeMap::new(),
        })
        .collect();
    let index: BTreeMap<String, usize> = nodes
        .iter()
        .enumerate()
        .map(|(position, node)| (node.id.clone(), position))
        .collect();
    for row in rows {
        let Some(position) = index.get(&row.task_id).copied() else {
            continue;
        };
        let node = &mut nodes[position];
        if row.source == "dropped" {
            node.dropped += 1;
        } else {
            node.kept += 1;
            *node.grades.entry(row.grade_family.clone()).or_default() += 1;
        }
    }
    nodes
}

fn task_payload(raw: &Option<String>) -> Option<TaskPayload> {
    let raw = raw.as_deref()?;
    TaskPayload::from_json(raw).ok()
}

fn payload_reason(payload: &TaskPayload) -> Option<String> {
    match payload {
        TaskPayload::Schema(payload) => payload.excluded_reason.clone(),
        TaskPayload::Route(payload) => payload.excluded_reason.clone(),
        TaskPayload::Requeue(payload) => Some(payload.reason.clone()),
    }
}

/// Requeue provenance for every stored requeue task, mirroring the
/// `requeue` section of `nasca explain` (including its chain).
///
/// Requeues are grouped by canonical task id once, so building every chain is
/// linear in the number of requeue rows (plus the map lookups).
fn collect_requeues(tasks: &[Task]) -> Vec<RequeueExplanation> {
    let requeue_tasks: Vec<&Task> = tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Requeue)
        .collect();
    let payloads: BTreeMap<&str, RequeuePayload> = requeue_tasks
        .iter()
        .filter_map(|task| requeue_payload(task).map(|payload| (task.id.as_str(), payload)))
        .collect();
    let mut by_canonical: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for task in &requeue_tasks {
        if let Some(canonical) = payloads
            .get(task.id.as_str())
            .and_then(|payload| payload.canonical_task_id.as_deref())
        {
            by_canonical
                .entry(canonical)
                .or_default()
                .push(task.id.as_str());
        }
    }
    requeue_tasks
        .iter()
        .filter_map(|task| {
            let payload = payloads.get(task.id.as_str())?.clone();
            let mut chain = vec![task.id.clone()];
            if let Some(canonical) = &payload.canonical_task_id {
                chain.push(canonical.clone());
                for other in by_canonical.get(canonical.as_str()).into_iter().flatten() {
                    if *other != task.id.as_str() {
                        chain.push((*other).to_owned());
                    }
                }
            }
            Some(RequeueExplanation {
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
            })
        })
        .collect()
}

/// `$ref` edges declared by verified route fragments.
fn collect_refs(fragments: &[VerifiedFragment]) -> Vec<RefEdge> {
    let mut refs = Vec::new();
    for fragment in fragments {
        let Ok(draft) = serde_json::from_str::<DraftFragment>(&fragment.fragment_json) else {
            continue;
        };
        let DraftFragment::Route(route) = draft else {
            continue;
        };
        let base = route_fragment_pointer(&route);
        if let Some(body) = &route.request_body
            && let Some(name) = &body.schema_ref
        {
            refs.push(RefEdge {
                from: append_token(&base, "requestBody"),
                to: schema_pointer(name),
                label: "request body".to_owned(),
            });
        }
        for (status, response) in &route.responses {
            if let Some(name) = response.schema_name() {
                refs.push(RefEdge {
                    from: append_token(&append_token(&base, "responses"), status),
                    to: schema_pointer(name),
                    label: format!("response {status}"),
                });
            }
        }
    }
    refs.sort();
    refs.dedup();
    refs
}

/// Route identities referencing each component schema, from verified route
/// drafts (`$ref` in request bodies and responses).
fn schema_route_identities(
    fragments: &[VerifiedFragment],
) -> BTreeMap<String, Vec<(String, String)>> {
    let mut routes: BTreeMap<String, BTreeSet<(String, String)>> = BTreeMap::new();
    for fragment in fragments {
        let Ok(draft) = serde_json::from_str::<DraftFragment>(&fragment.fragment_json) else {
            continue;
        };
        let elements = flatten_fragment(&draft);
        let DraftFragment::Route(route) = draft else {
            continue;
        };
        let identity = (route.method.as_str().to_owned(), route.path.clone());
        for element in elements {
            if let Some(target) = element.ref_target {
                routes.entry(target).or_default().insert(identity.clone());
            }
        }
    }
    routes
        .into_iter()
        .map(|(schema, routes)| (schema, routes.into_iter().collect()))
        .collect()
}

fn route_fragment_pointer(route: &RouteFragment) -> String {
    if is_static_fallback_route(route) {
        static_fallback_pointer()
    } else {
        route_pointer(route.method.as_str(), &route.path)
    }
}

/// Free-text descriptions declared by verified drafts, keyed by the canonical
/// pointer of the element they annotate.
fn collect_descriptions(fragments: &[VerifiedFragment]) -> BTreeMap<String, String> {
    let mut descriptions = BTreeMap::new();
    for fragment in fragments {
        let Ok(draft) = serde_json::from_str::<DraftFragment>(&fragment.fragment_json) else {
            continue;
        };
        match draft {
            DraftFragment::Schema(schema) => {
                let base = schema_pointer(&schema.name);
                if let Some(text) = &schema.description {
                    descriptions.insert(append_token(&base, "description"), text.clone());
                }
                collect_property_descriptions(
                    &mut descriptions,
                    &append_token(&base, "properties"),
                    &schema.properties,
                );
            }
            DraftFragment::Route(route) => {
                let base = route_fragment_pointer(&route);
                if let Some(text) = &route.summary {
                    descriptions.insert(append_token(&base, "summary"), text.clone());
                }
                if let Some(text) = &route.description {
                    descriptions.insert(append_token(&base, "description"), text.clone());
                }
                for (index, parameter) in route.parameters.iter().enumerate() {
                    let pointer =
                        append_token(&append_token(&base, "parameters"), &index.to_string());
                    if let Some(text) = &parameter.description {
                        descriptions.insert(append_token(&pointer, "description"), text.clone());
                    }
                }
                if let Some(body) = &route.request_body {
                    let pointer = append_token(&base, "requestBody");
                    if let Some(text) = &body.description {
                        descriptions.insert(append_token(&pointer, "description"), text.clone());
                    }
                    collect_property_descriptions(
                        &mut descriptions,
                        &append_token(&pointer, "properties"),
                        &body.properties,
                    );
                }
                for (status, response) in &route.responses {
                    let pointer = append_token(&append_token(&base, "responses"), status);
                    if let Some(text) = &response.description {
                        descriptions.insert(append_token(&pointer, "description"), text.clone());
                    }
                    collect_property_descriptions(
                        &mut descriptions,
                        &append_token(&pointer, "properties"),
                        &response.properties,
                    );
                    if let Some(items) = &response.items {
                        collect_property_description(
                            &mut descriptions,
                            &append_token(&pointer, "items"),
                            items,
                        );
                    }
                    for (header, draft) in &response.headers {
                        let header_pointer =
                            append_token(&append_token(&pointer, "headers"), header);
                        collect_property_description(&mut descriptions, &header_pointer, draft);
                    }
                }
            }
        }
    }
    descriptions
}

fn collect_property_descriptions(
    descriptions: &mut BTreeMap<String, String>,
    base: &str,
    properties: &BTreeMap<String, PropertyDraft>,
) {
    for (name, property) in properties {
        collect_property_description(descriptions, &append_token(base, name), property);
    }
}

fn collect_property_description(
    descriptions: &mut BTreeMap<String, String>,
    pointer: &str,
    property: &PropertyDraft,
) {
    if let Some(text) = &property.description {
        descriptions.insert(append_token(pointer, "description"), text.clone());
    }
    collect_property_descriptions(
        descriptions,
        &append_token(pointer, "properties"),
        &property.properties,
    );
    if let Some(items) = &property.items {
        collect_property_description(descriptions, &append_token(pointer, "items"), items);
    }
}

/// Requeue payload of a task, when its stored payload parses as one.
#[must_use]
pub fn requeue_payload(task: &Task) -> Option<RequeuePayload> {
    match task_payload(&task.payload_json)? {
        TaskPayload::Requeue(payload) => Some(payload),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{KeptElementRecord, Rate, Report};
    use crate::completeness::CompletenessReport;
    use crate::core::discovery::{Method, Transport};
    use crate::io::probe_runner::{ProbeRunSummary, StepSummary};
    use crate::io::store::{ProbeRun, TaskStatus};
    use serde_json::json;

    fn citation(file: &str) -> Citation {
        Citation {
            file: file.to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "snippet".to_owned(),
        }
    }

    fn task(id: &str, kind: TaskKind, status: TaskStatus) -> Task {
        let mut task = Task::pending(id, kind, id.split_once(':').map_or(id, |(_, rest)| rest));
        task.status = status;
        task
    }

    fn fragment(
        task_id: &str,
        evidence: FragmentEvidence,
        draft: DraftFragment,
    ) -> VerifiedFragment {
        VerifiedFragment {
            task_id: task_id.to_owned(),
            kind: "route".to_owned(),
            target_key: String::new(),
            fragment_json: serde_json::to_string(&draft).expect("draft json"),
            evidence_json: serde_json::to_string(&evidence).expect("evidence json"),
            kept_element_count: evidence.kept.len(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            verified_commit: String::new(),
            nasca_version: "test".to_owned(),
            verified_at: "2026-01-01T00:00:00Z".to_owned(),
        }
    }

    fn empty_report() -> Report {
        Report {
            schema_coverage: crate::app::SchemaCoverage::default(),
            route_coverage: crate::app::RouteCoverage {
                total: 0,
                done: 0,
                pending: 0,
                claimed: 0,
                excluded: 0,
                unaccounted: 0,
                excluded_reasons: BTreeMap::new(),
            },
            drop_rate: crate::app::DropRate {
                dropped: 0,
                kept: 0,
                proposed: 0,
                rate: Rate::from_counts(0, 0),
                by_element_kind: BTreeMap::new(),
                by_drop_reason: BTreeMap::new(),
            },
            evidence_mix: crate::app::EvidenceMix {
                total: 0,
                static_count: 0,
                cited: 0,
                inferred: 0,
                observed: 0,
            },
            dependencies: crate::app::DependencyStats::default(),
            hygiene: crate::app::HygieneStats {
                requeue_tasks: 0,
                pending: 0,
                claimed: 0,
                done: 0,
                excluded: 0,
                by_reason: BTreeMap::new(),
                hygiene_findings: 0,
                by_hygiene_finding: BTreeMap::new(),
            },
            type_mismatches: crate::type_mismatch::TypeMismatchReport::default(),
            semantic_findings: crate::semantic_checks::SemanticFindingReport::default(),
            completeness: CompletenessReport::default(),
            probes: crate::app::ProbeStats {
                runs: 0,
                finished: 0,
                unfinished: 0,
                entries: Vec::new(),
            },
        }
    }

    fn route_draft() -> DraftFragment {
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            crate::core::fragment::ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: Some("Thing".to_owned()),
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation("src/server.rs"),
                description: None,
            },
        );
        DraftFragment::Route(Box::new(RouteFragment {
            task_id: "route:GET /things".to_owned(),
            method: Method::Get,
            operation_id: None,
            path: "/things".to_owned(),
            transport: Transport::Http,
            operation_citation: citation("src/server.rs"),
            handler_citation: citation("src/server.rs"),
            summary: None,
            description: Some("Things <script>alert(1)</script>".to_owned()),
            security: None,
            parameters: Vec::new(),
            request_body: None,
            responses,
        }))
    }

    #[test]
    fn grade_families_cover_every_spelling() {
        assert_eq!(grade_family("static"), "static");
        assert_eq!(grade_family("cited"), "cited");
        assert_eq!(grade_family("inferred"), "inferred");
        assert_eq!(grade_family("observed"), "unknown");
        assert_eq!(grade_family("observed:3"), "observed");
        assert_eq!(grade_family("mystery"), "unknown");
    }

    #[test]
    fn build_records_kept_and_dropped_rows_refs_and_descriptions() {
        let route_task = task("route:GET /things", TaskKind::Route, TaskStatus::Done);
        let evidence = FragmentEvidence {
            task_id: route_task.id.clone(),
            kind: "route".to_owned(),
            target_key: "GET /things".to_owned(),
            kept: vec![KeptElementRecord {
                pointer: "/paths/GET ~1things/responses/200".to_owned(),
                element_kind: "statusCode".to_owned(),
                evidence: "cited".to_owned(),
                citation: Some(citation("src/server.rs")),
                gate_verified: true,
                depends_on: Vec::new(),
                dependency_status: None,
            }],
        };
        let draft = route_draft();
        let fragments = vec![fragment(&route_task.id, evidence, draft)];
        let drops = vec![DropRecord::new(
            "route:GET /things",
            "responseField",
            "/paths/GET ~1things/responses/200/properties/ghost",
            "anchorMismatch",
            serde_json::to_string(&Some(citation("src/<script>alert(1)</script>.rs")))
                .expect("citation json"),
            "2026-01-01T00:00:00Z",
        )];
        let data = build(
            &empty_report(),
            &[route_task],
            &drops,
            &fragments,
            &[] as &[ProbeRun],
            None,
        );
        assert_eq!(data.rows.len(), 2);
        assert_eq!(data.rows[0].source, "kept");
        assert_eq!(data.rows[0].grade_family, "cited");
        assert_eq!(data.rows[0].status, "done");
        assert_eq!(data.rows[0].snippet.as_deref(), Some("snippet"));
        assert_eq!(data.rows[0].verification.as_deref(), Some("unknown"));
        assert_eq!(data.rows[1].source, "dropped");
        assert_eq!(data.rows[1].grade_family, "dropped");
        assert_eq!(
            data.refs,
            vec![RefEdge {
                from: "/paths/GET ~1things/responses/200".to_owned(),
                to: "/components/schemas/Thing".to_owned(),
                label: "response 200".to_owned(),
            }]
        );
        assert!(
            data.descriptions
                .values()
                .any(|text| text.contains("<script>alert(1)</script>")),
            "{:?}",
            data.descriptions
        );
        assert_eq!(data.facets.grades.get("cited"), Some(&1));
        assert_eq!(data.facets.grades.get("dropped"), Some(&1));
        assert_eq!(data.tasks.len(), 1);
        assert_eq!(data.tasks[0].kept, 1);
        assert_eq!(data.tasks[0].dropped, 1);
        assert!(data.requeues.is_empty());
    }

    fn step(name: &str, method: &str, path: &str, matched: bool) -> StepSummary {
        StepSummary {
            name: name.to_owned(),
            method: method.to_owned(),
            path_template: path.to_owned(),
            status: Some(200),
            status_matched: matched,
            expected_status: vec![200],
            unauthenticated_status: None,
            saved_variables: Vec::new(),
            response_json_present: true,
            response_content_type: Some("application/json".to_owned()),
            error: None,
            negative: None,
        }
    }

    #[test]
    fn route_identities_follow_explain_rules() {
        let route_task = task("route:GET /things", TaskKind::Route, TaskStatus::Done);
        let mut fallback_task = task("route:GET /*", TaskKind::Route, TaskStatus::Done);
        fallback_task.transport = Some("static_fallback".to_owned());
        let schema_task = task("schema:Thing", TaskKind::Schema, TaskStatus::Done);
        let mut payload = RequeuePayload::new("requeue:Thing", "Thing", "type-mismatch");
        payload.canonical_task_id = Some("schema:Thing".to_owned());
        let mut requeue_task = task("requeue:Thing", TaskKind::Requeue, TaskStatus::Pending);
        requeue_task.payload_json = Some(
            TaskPayload::Requeue(payload)
                .to_json()
                .expect("requeue payload"),
        );
        let tasks = [route_task, fallback_task, schema_task, requeue_task];
        let tasks_by_id: BTreeMap<&str, &Task> =
            tasks.iter().map(|task| (task.id.as_str(), task)).collect();
        let evidence = FragmentEvidence {
            task_id: "route:GET /things".to_owned(),
            kind: "route".to_owned(),
            target_key: "GET /things".to_owned(),
            kept: Vec::new(),
        };
        let fragments = vec![fragment("route:GET /things", evidence, route_draft())];
        let schema_routes = schema_route_identities(&fragments);
        let route = vec![("GET".to_owned(), "/things".to_owned())];
        assert_eq!(
            route_identities("route:GET /things", &tasks_by_id, &schema_routes, 0),
            route
        );
        assert_eq!(
            route_identities("schema:Thing", &tasks_by_id, &schema_routes, 0),
            route
        );
        assert_eq!(
            route_identities("requeue:Thing", &tasks_by_id, &schema_routes, 0),
            route
        );
        // A static fallback is still a route identity, matching explain.
        assert_eq!(
            route_identities("route:GET /*", &tasks_by_id, &schema_routes, 0),
            vec![("GET".to_owned(), "/*".to_owned())]
        );
    }

    #[test]
    fn probe_attribution_filters_unmatched_normalizes_and_sorts_steps() {
        let run = ProbeRun {
            id: Some(7),
            base_url: "http://127.0.0.1:9090".to_owned(),
            started_at: "2026-01-01T00:00:00Z".to_owned(),
            finished_at: Some("2026-01-01T00:00:01Z".to_owned()),
            summary_json: Some(
                serde_json::to_string(&ProbeRunSummary {
                    base_url: "http://127.0.0.1:9090".to_owned(),
                    auth_configured: false,
                    steps: vec![
                        step("zeta", "GET", "/things/:id", true),
                        step("alpha", "get", "/things/{id}", true),
                        step("alpha", "GET", "/things/{id}", true),
                        step("skipped", "GET", "/things/{id}", false),
                        step("other", "GET", "/elsewhere", true),
                    ],
                    all_statuses_matched: false,
                    has_errors: false,
                })
                .expect("summary json"),
            ),
        };
        let identities = vec![("GET".to_owned(), "/things/{id}".to_owned())];
        let runs = crate::explain::matching_probe_runs(&[run], &identities);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].steps, vec!["alpha".to_owned(), "zeta".to_owned()]);
    }

    #[test]
    fn descriptions_are_keyed_at_the_description_element() {
        use crate::core::fragment::{SchemaFragment, SchemaType, SourceKind};
        let draft = DraftFragment::Schema(SchemaFragment {
            constraints: crate::core::fragment::Constraints::default(),
            schema_type: crate::core::fragment::SchemaType::Object,
            task_id: "schema:Thing".to_owned(),
            name: "Thing".to_owned(),
            source_kind: SourceKind::DeterministicStatic,
            citation: citation("src/models.rs"),
            description: Some("schema description".to_owned()),
            properties: BTreeMap::from([(
                "id".to_owned(),
                PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    schema_type: SchemaType::String,
                    format: None,
                    schema_ref: None,
                    required: true,
                    nullable: false,
                    citation: citation("src/models.rs"),
                    description: Some("field description".to_owned()),
                    properties: BTreeMap::new(),
                    items: None,
                },
            )]),
        });
        let evidence = FragmentEvidence {
            task_id: "schema:Thing".to_owned(),
            kind: "schema".to_owned(),
            target_key: "Thing".to_owned(),
            kept: Vec::new(),
        };
        let descriptions = collect_descriptions(&[fragment("schema:Thing", evidence, draft)]);
        assert_eq!(
            descriptions
                .get("/components/schemas/Thing/description")
                .map(String::as_str),
            Some("schema description")
        );
        assert_eq!(
            descriptions
                .get("/components/schemas/Thing/properties/id/description")
                .map(String::as_str),
            Some("field description")
        );
    }

    #[test]
    fn requeues_carry_reason_and_chain() {
        let mut payload = RequeuePayload::new("requeue:Thing", "Thing", "type-mismatch");
        payload.canonical_task_id = Some("schema:Thing".to_owned());
        payload.pointer = Some("/components/schemas/Thing/properties/id".to_owned());
        let mut requeue = Task::pending("requeue:Thing", TaskKind::Requeue, "Thing");
        requeue.payload_json = Some(
            TaskPayload::Requeue(payload)
                .to_json()
                .expect("requeue payload"),
        );
        let requeues = collect_requeues(&[requeue]);
        assert_eq!(requeues.len(), 1);
        assert_eq!(requeues[0].reason, "type-mismatch");
        assert_eq!(
            requeues[0].chain,
            vec!["requeue:Thing".to_owned(), "schema:Thing".to_owned()]
        );
    }

    #[test]
    fn empty_workspace_builds_empty_data() {
        let data = build(&empty_report(), &[], &[], &[], &[] as &[ProbeRun], None);
        assert!(data.rows.is_empty());
        assert!(data.refs.is_empty());
        assert!(data.tasks.is_empty());
        assert!(data.requeues.is_empty());
        assert!(data.descriptions.is_empty());
        assert_eq!(
            serde_json::to_value(&data).expect("json")["rows"],
            json!([])
        );
    }
}
