use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::app::{App, AppError};
use crate::completeness::{CompletenessRow, CompletenessStatus};
use crate::core::dependency::Dependency;
use crate::core::fragment::{Citation, DraftFragment};
use crate::io::pointer::{emitted_path, flatten_fragment, stored_spellings};
use crate::io::store::TaskKind;

use super::common::*;

/// One impact query: a pointer, task id, schema name, route key, or file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImpactQuery {
    /// Target spelling.
    pub target: String,
    /// Optional line narrowing a file target.
    pub line: Option<u32>,
    /// Maximum items per result section.
    pub limit: usize,
    /// Items to skip in every result section before the returned page.
    pub offset: usize,
}

/// One task matched by an [`ImpactQuery`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactTaskRef {
    /// Canonical task id.
    pub task_id: String,
    /// Task kind (`schema`, `route`, `requeue`).
    pub kind: String,
    /// Lifecycle status.
    pub status: String,
    /// Canonical target key.
    pub target_key: String,
}

/// One route depending on an [`ImpactQuery`] target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactRoute {
    /// Route task id.
    pub task_id: String,
    /// `METHOD /path`.
    pub operation: String,
    /// Task lifecycle status.
    pub status: String,
    /// Why the route is a dependent, sorted and de-duplicated.
    pub reasons: Vec<String>,
    /// Kept elements stored for the route.
    pub kept: usize,
    /// Probe runs attributed to the route.
    pub observed_runs: usize,
}

/// One declared dependency matching an [`ImpactQuery`] target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactDependency {
    /// Owning task id.
    pub task_id: String,
    /// Pointer of the element carrying the dependency.
    pub pointer: String,
    /// The recorded dependency.
    pub dependency: Dependency,
}

/// One stored fragment element citing the queried file/line/pointer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactCitation {
    /// Owning task id.
    pub task_id: String,
    /// Element pointer, when the citation belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// Element kind, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_kind: Option<String>,
    /// Where the citation was found: `fragment`, `handler`, `kept`, or `drop`.
    pub source: String,
    /// Evidence grade for kept elements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<String>,
    /// Drop reason for rejected elements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_reason: Option<String>,
    /// The stored citation.
    pub citation: Citation,
}

/// One requeue task affecting an [`ImpactQuery`] target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactRequeue {
    /// Requeue task id.
    pub task_id: String,
    /// Lifecycle status.
    pub status: String,
    /// Stable requeue reason.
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
    /// Vimanam hygiene finding code, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hygiene_finding: Option<String>,
    /// Why a dependency went stale, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_reason: Option<String>,
}

/// Total counts for each [`ImpactResult`] section before truncation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactCounts {
    /// Matched tasks.
    pub matched_tasks: usize,
    /// Dependent routes.
    pub dependent_routes: usize,
    /// Matching dependency edges.
    pub dependency_edges: usize,
    /// Matching citations.
    pub citing_fragments: usize,
    /// Matching requeues.
    pub requeues: usize,
    /// Matching completeness unknowns.
    pub completeness_unknowns: usize,
}

/// Bounded result of [`impact`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactResult {
    /// Target as queried (trimmed).
    pub target: String,
    /// Whether anything in stored state matched the target.
    pub resolved: bool,
    /// Matched tasks.
    pub matched_tasks: Vec<ImpactTaskRef>,
    /// Routes depending on the target.
    pub dependent_routes: Vec<ImpactRoute>,
    /// Declared dependencies matching the target.
    pub dependency_edges: Vec<ImpactDependency>,
    /// Stored citations matching the target file/line/pointer.
    pub citing_fragments: Vec<ImpactCitation>,
    /// Requeue tasks affecting the target.
    pub requeues: Vec<ImpactRequeue>,
    /// Completeness rows classified `unknown` for the target.
    pub completeness_unknowns: Vec<CompletenessRow>,
    /// Section totals before truncation.
    pub counts: ImpactCounts,
    /// Whether any section was truncated.
    pub truncated: bool,
    /// Resolution notes.
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Find what depends on a pointer, task, schema, route key, or file.
pub fn impact(app: &App, query: &ImpactQuery) -> Result<ImpactResult, AppError> {
    let inputs = load_inputs(app)?;
    Ok(impact_in(query, &inputs.inputs()))
}

/// Pure [`impact`] over loaded rows.
#[must_use]
pub fn impact_in(query: &ImpactQuery, inputs: &QueryInputs<'_>) -> ImpactResult {
    let target = query.target.trim();
    let limit = query.limit.max(1);
    let (file_target, file_line) = split_file_line(target);
    let line = query.line.or(file_line);

    let mut matched_task_ids: BTreeSet<String> = BTreeSet::new();
    let mut schema_names: BTreeSet<String> = BTreeSet::new();
    let mut route_keys: BTreeSet<String> = BTreeSet::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    let pointers: BTreeSet<String> = if target.starts_with('/') {
        let route_keys = inputs
            .tasks
            .iter()
            .filter(|task| task.kind == TaskKind::Route)
            .map(|task| task.target_key.as_str());
        let mut pointers = BTreeSet::from([target.to_owned()]);
        pointers.extend(stored_spellings(target, route_keys));
        pointers
    } else {
        BTreeSet::new()
    };

    // Exact task id.
    for task in inputs.tasks {
        if task.id == target {
            matched_task_ids.insert(task.id.clone());
        }
    }
    // Schema name / schema pointer / `schema:` task spelling.
    let schema_candidates = schema_target_names(target);
    for task in inputs.tasks {
        if task.kind == TaskKind::Schema
            && schema_candidates
                .iter()
                .any(|name| task.target_key.eq_ignore_ascii_case(name))
        {
            schema_names.insert(task.target_key.clone());
            matched_task_ids.insert(task.id.clone());
        }
    }
    for pointer in &pointers {
        if let Some(name) = schema_name_from_pointer(pointer) {
            schema_names.insert(name);
        }
    }
    // A schema pointer denotes the same schema by name for dependency
    // matching as a bare schema name does.
    names.extend(schema_names.iter().cloned());
    // Route key.
    for task in inputs.tasks {
        let emitted = task
            .target_key
            .split_once(' ')
            .map(|(method, path)| format!("{method} {}", emitted_path(path)));
        if task.kind == TaskKind::Route
            && (route_key_matches(&task.target_key, target)
                || emitted.is_some_and(|key| route_key_matches(&key, target)))
        {
            route_keys.insert(task.target_key.clone());
            matched_task_ids.insert(task.id.clone());
        }
    }
    // Declared dependency names and stored schema names.
    for fragment in inputs.fragments {
        if let Some(stored) = evidence_of(fragment) {
            for kept in &stored.kept {
                for dependency in &kept.depends_on {
                    if let Some(name) = dependency.name.as_deref()
                        && name_matches(name, target)
                    {
                        names.insert(name.to_owned());
                    }
                }
            }
        }
        if let Some(DraftFragment::Schema(schema)) = draft_of(fragment)
            && name_matches(&schema.name, target)
        {
            names.insert(schema.name.clone());
            schema_names.insert(schema.name.clone());
        }
    }

    // Pointer resolution: a canonical-pointer target matches stored element
    // pointers from fragment drafts, kept evidence, and drops. Matching an
    // element marks its owning task, so a route pointer selects that route and
    // a schema pointer selects that schema.
    if !pointers.is_empty() {
        for fragment in inputs.fragments {
            if let Some(draft) = draft_of(fragment)
                && flatten_fragment(&draft).iter().any(|element| {
                    pointers
                        .iter()
                        .any(|prefix| pointer_matches(&element.pointer, prefix))
                })
            {
                matched_task_ids.insert(fragment.task_id.clone());
            }
            if let Some(stored) = evidence_of(fragment)
                && stored.kept.iter().any(|kept| {
                    pointers
                        .iter()
                        .any(|prefix| pointer_matches(&kept.pointer, prefix))
                })
            {
                matched_task_ids.insert(fragment.task_id.clone());
            }
        }
        for drop in inputs.drops {
            if pointers
                .iter()
                .any(|prefix| pointer_matches(&drop.pointer, prefix))
            {
                matched_task_ids.insert(drop.task_id.clone());
            }
        }
    }

    // Matched task rows (including requeues whose canonical owner matched).
    for task in inputs.tasks {
        let matched = matched_task_ids.contains(&task.id)
            || (task.kind == TaskKind::Schema && schema_names.contains(&task.target_key))
            || (task.kind == TaskKind::Route && route_keys.contains(&task.target_key));
        if matched {
            matched_task_ids.insert(task.id.clone());
        }
    }
    let requeue_dependents: Vec<String> = inputs
        .tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Requeue)
        .filter(|task| {
            requeue_payload(task)
                .and_then(|payload| payload.canonical_task_id)
                .is_some_and(|canonical| matched_task_ids.contains(&canonical))
        })
        .map(|task| task.id.clone())
        .collect();
    matched_task_ids.extend(requeue_dependents);

    let mut matched_tasks: Vec<ImpactTaskRef> = inputs
        .tasks
        .iter()
        .filter(|task| matched_task_ids.contains(&task.id))
        .map(|task| ImpactTaskRef {
            task_id: task.id.clone(),
            kind: task.kind.as_str().to_owned(),
            status: task.status.as_str().to_owned(),
            target_key: task.target_key.clone(),
        })
        .collect();
    matched_tasks.sort_by(|left, right| left.task_id.cmp(&right.task_id));

    // Every route's schemas and citations, plus dependency edges.
    let mut dependent_routes: Vec<ImpactRoute> = Vec::new();
    let mut dependency_edges: Vec<ImpactDependency> = Vec::new();
    let mut citing_fragments: Vec<ImpactCitation> = Vec::new();
    for task in inputs.tasks {
        if task.kind != TaskKind::Route {
            continue;
        }
        let Some((method, path)) = route_parts(task) else {
            continue;
        };
        let payload = route_payload(task);
        let fragment = inputs.fragments.iter().find(|row| row.task_id == task.id);
        let draft = fragment.and_then(draft_of);
        let route = match &draft {
            Some(DraftFragment::Route(route)) => Some(route.as_ref()),
            _ => None,
        };
        let mut reasons: BTreeSet<String> = BTreeSet::new();
        if matched_task_ids.contains(&task.id) || route_keys.contains(&task.target_key) {
            reasons.insert("target".to_owned());
        }
        if let Some(route) = route {
            for element in flatten_fragment(&DraftFragment::Route(Box::new(route.clone()))) {
                let pointer_hit = pointers
                    .iter()
                    .any(|prefix| pointer_matches(&element.pointer, prefix));
                if pointer_hit {
                    reasons.insert("target".to_owned());
                }
                if let Some(reference) = element.ref_target.as_deref()
                    && let Some(name) = schema_name_from_pointer(reference)
                    && schema_names.contains(&name)
                {
                    reasons.insert(format!("schema {name}"));
                }
                if let Some(citation) = element.citation.as_ref() {
                    let citation_hit = citation_matches(citation, &file_target, line);
                    if citation_hit {
                        reasons.insert("cites target".to_owned());
                    }
                    if citation_hit || pointer_hit {
                        citing_fragments.push(ImpactCitation {
                            task_id: task.id.clone(),
                            pointer: Some(element.pointer.clone()),
                            element_kind: element.kind.map(|kind| kind.as_str().to_owned()),
                            source: "fragment".to_owned(),
                            grade: None,
                            drop_reason: None,
                            citation: citation.clone(),
                        });
                    }
                }
            }
            if citation_matches(&route.handler_citation, &file_target, line) {
                reasons.insert("cites target".to_owned());
                citing_fragments.push(ImpactCitation {
                    task_id: task.id.clone(),
                    pointer: None,
                    element_kind: Some("handler".to_owned()),
                    source: "handler".to_owned(),
                    grade: None,
                    drop_reason: None,
                    citation: route.handler_citation.clone(),
                });
            }
        }
        if let Some(payload) = payload.as_ref() {
            for seed in &payload.schema_seeds {
                if schema_names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(seed))
                {
                    reasons.insert(format!("handler seed {seed}"));
                }
            }
        }
        let mut kept_count = 0usize;
        if let Some(row) = fragment
            && let Some(stored) = evidence_of(row)
        {
            for kept in &stored.kept {
                kept_count += 1;
                let pointer_hit = pointers
                    .iter()
                    .any(|prefix| pointer_matches(&kept.pointer, prefix));
                for dependency in &kept.depends_on {
                    if dependency_matches(dependency, &file_target, line, &names) || pointer_hit {
                        reasons.insert(format!("dependency {}", dependency.kind.as_str()));
                    }
                }
            }
        }
        let observed_runs =
            crate::explain::matching_probe_runs(inputs.probe_runs, &[(method, path.clone())]).len();
        if !reasons.is_empty() {
            dependent_routes.push(ImpactRoute {
                task_id: task.id.clone(),
                operation: task.target_key.clone(),
                status: task.status.as_str().to_owned(),
                reasons: reasons.into_iter().collect(),
                kept: kept_count,
                observed_runs,
            });
        }
    }
    dependent_routes.sort_by(|left, right| left.operation.cmp(&right.operation));
    // Kept evidence and declared dependencies from every fragment kind, so a
    // schema's own citation and dependencies are included, not only routes'.
    for task in inputs.tasks {
        let Some(row) = inputs.fragments.iter().find(|row| row.task_id == task.id) else {
            continue;
        };
        let Some(stored) = evidence_of(row) else {
            continue;
        };
        for kept in &stored.kept {
            let pointer_hit = pointers
                .iter()
                .any(|prefix| pointer_matches(&kept.pointer, prefix));
            if let Some(citation) = kept.citation.as_ref() {
                let citation_hit = citation_matches(citation, &file_target, line);
                if citation_hit || pointer_hit {
                    citing_fragments.push(ImpactCitation {
                        task_id: task.id.clone(),
                        pointer: Some(kept.pointer.clone()),
                        element_kind: Some(kept.element_kind.clone()),
                        source: "kept".to_owned(),
                        grade: Some(kept.evidence.clone()),
                        drop_reason: None,
                        citation: citation.clone(),
                    });
                }
            }
            for dependency in &kept.depends_on {
                if dependency_matches(dependency, &file_target, line, &names) || pointer_hit {
                    dependency_edges.push(ImpactDependency {
                        task_id: task.id.clone(),
                        pointer: kept.pointer.clone(),
                        dependency: dependency.clone(),
                    });
                }
            }
        }
    }
    dependency_edges.sort_by(|left, right| {
        left.task_id
            .cmp(&right.task_id)
            .then_with(|| left.pointer.cmp(&right.pointer))
            .then_with(|| left.dependency.cmp(&right.dependency))
    });
    dependency_edges.dedup();
    for drop in inputs.drops {
        let pointer_hit = pointers
            .iter()
            .any(|prefix| pointer_matches(&drop.pointer, prefix));
        if let Some(citation) = citation_of_drop(drop)
            && (citation_matches(&citation, &file_target, line) || pointer_hit)
        {
            citing_fragments.push(ImpactCitation {
                task_id: drop.task_id.clone(),
                pointer: Some(drop.pointer.clone()),
                element_kind: Some(drop.element_kind.clone()),
                source: "drop".to_owned(),
                grade: None,
                drop_reason: Some(drop.drop_reason.clone()),
                citation,
            });
        }
    }
    citing_fragments.sort_by(|left, right| {
        left.task_id
            .cmp(&right.task_id)
            .then_with(|| left.pointer.cmp(&right.pointer))
            .then_with(|| left.source.cmp(&right.source))
            .then_with(|| left.citation.file.cmp(&right.citation.file))
            .then_with(|| left.citation.start_line.cmp(&right.citation.start_line))
    });
    citing_fragments.dedup();

    let dependent_route_ids: BTreeSet<String> = dependent_routes
        .iter()
        .map(|route| route.task_id.clone())
        .collect();
    let mut requeues: Vec<ImpactRequeue> = Vec::new();
    for task in inputs.tasks {
        if task.kind != TaskKind::Requeue {
            continue;
        }
        let Some(payload) = requeue_payload(task) else {
            continue;
        };
        let canonical_matches = payload
            .canonical_task_id
            .as_deref()
            .is_some_and(|canonical| {
                matched_task_ids.contains(canonical) || dependent_route_ids.contains(canonical)
            });
        let pointer_match = payload.pointer.as_deref().is_some_and(|pointer| {
            pointers
                .iter()
                .any(|prefix| pointer_matches(pointer, prefix))
        });
        let target_matches =
            schema_names.contains(&payload.target_key) || route_keys.contains(&payload.target_key);
        let self_match = task.id == target;
        if canonical_matches || pointer_match || target_matches || self_match {
            requeues.push(ImpactRequeue {
                task_id: task.id.clone(),
                status: task.status.as_str().to_owned(),
                reason: payload.reason,
                canonical_task_id: payload.canonical_task_id,
                pointer: payload.pointer,
                element_kind: payload.element_kind,
                hygiene_finding: payload.hygiene_finding,
                dependency_reason: payload.dependency_reason,
            });
        }
    }
    requeues.sort_by(|left, right| left.task_id.cmp(&right.task_id));

    let mut completeness_unknowns: Vec<CompletenessRow> = inputs
        .completeness
        .rows
        .iter()
        .filter(|row| row.status == CompletenessStatus::Unknown)
        .filter(|row| {
            matched_task_ids.contains(&row.subject)
                || dependent_route_ids.contains(&row.subject)
                || schema_names
                    .iter()
                    .any(|name| row.subject == format!("schema:{name}"))
                || row.workspace_pointer().is_some_and(|pointer| {
                    pointers
                        .iter()
                        .any(|prefix| pointer_matches(pointer, prefix))
                })
        })
        .cloned()
        .collect();
    completeness_unknowns.sort_by(|left, right| {
        left.subject
            .cmp(&right.subject)
            .then_with(|| left.capability.cmp(&right.capability))
    });

    let counts = ImpactCounts {
        matched_tasks: matched_tasks.len(),
        dependent_routes: dependent_routes.len(),
        dependency_edges: dependency_edges.len(),
        citing_fragments: citing_fragments.len(),
        requeues: requeues.len(),
        completeness_unknowns: completeness_unknowns.len(),
    };
    let resolved = counts.matched_tasks > 0
        || counts.dependent_routes > 0
        || counts.dependency_edges > 0
        || counts.citing_fragments > 0
        || counts.requeues > 0
        || counts.completeness_unknowns > 0;

    let mut notes = Vec::new();
    if !schema_names.is_empty() {
        notes.push(format!(
            "matched schema(s): {}",
            schema_names.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if !route_keys.is_empty() {
        notes.push(format!(
            "matched route(s): {}",
            route_keys.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if !pointers.is_empty() {
        notes.push(format!(
            "matched pointer prefix(es): {}",
            pointers.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if let Some(line) = line {
        notes.push(format!("restricted to line {line} of matching citations"));
    }
    if !resolved {
        notes.push(format!(
            "no stored task, schema, route, pointer, dependency, or citation matched {target:?}"
        ));
    }

    let offset = query.offset;
    let (matched_tasks, a) = take_page(matched_tasks, offset, limit);
    let (dependent_routes, b) = take_page(dependent_routes, offset, limit);
    let (dependency_edges, c) = take_page(dependency_edges, offset, limit);
    let (citing_fragments, d) = take_page(citing_fragments, offset, limit);
    let (requeues, e) = take_page(requeues, offset, limit);
    let (completeness_unknowns, f) = take_page(completeness_unknowns, offset, limit);

    ImpactResult {
        target: target.to_owned(),
        resolved,
        matched_tasks,
        dependent_routes,
        dependency_edges,
        citing_fragments,
        requeues,
        completeness_unknowns,
        counts,
        truncated: a || b || c || d || e || f,
        notes,
    }
}
