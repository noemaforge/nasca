use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::app::{App, AppError};
use crate::core::fragment::DraftFragment;
use crate::io::pointer::{
    append_token, flatten_route_fragment, flatten_schema_fragment, route_pointer, schema_pointer,
};
use crate::io::store::TaskKind;

use super::MAX_USAGE_DEPTH;
use super::common::*;

/// Input for [`usages`]: a schema name or canonical schema pointer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsagesQuery {
    /// Schema name (`User`, `schema:User`) or schema pointer
    /// (`/components/schemas/User`).
    pub target: String,
    /// Maximum operation usages returned.
    pub limit: usize,
    /// Operation usages skipped before the returned page.
    pub offset: usize,
}

/// One operation that references a schema directly or transitively through
/// `$ref` chains.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationUsage {
    /// Route task id (`route:GET /api/runs`).
    pub task_id: String,
    /// Canonical operation key (`GET /api/runs`).
    pub operation: String,
    /// HTTP method.
    pub method: String,
    /// Route path.
    pub path: String,
    /// Route task status when stored.
    pub status: String,
    /// Canonical operation pointer.
    pub operation_pointer: String,
    /// Schema names from the first schema the operation references through
    /// the target schema, ending at the queried schema.
    pub schema_chain: Vec<String>,
    /// Canonical `$ref` pointer at each hop, in operation-to-target order.
    pub reference_path: Vec<String>,
    /// Number of intermediate schema hops (`schema_chain.len() - 1`; `0` is a
    /// direct operation reference).
    pub depth: usize,
}

/// Bounded result of [`usages`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsagesResult {
    /// Target as queried (trimmed).
    pub target: String,
    /// Canonical stored schema name when resolved, otherwise the queried
    /// target spelling unchanged (trimmed).
    pub schema: String,
    /// Whether the queried schema exists in stored state.
    pub resolved: bool,
    /// Referencing operations for this page, sorted by `(path, method,
    /// task_id)`.
    pub operations: Vec<OperationUsage>,
    /// Total referencing operations before paging.
    pub total: usize,
    /// Operation usages returned.
    pub returned: usize,
    /// Operation usages skipped.
    pub offset: usize,
    /// Whether `total > offset + returned`.
    pub truncated: bool,
    /// Maximum schema-reference nesting followed.
    pub depth_limit: usize,
    /// Resolution and traversal notes.
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
struct RouteUsageInfo {
    task_id: String,
    operation: String,
    method: String,
    path: String,
    status: String,
    operation_pointer: String,
}

#[derive(Debug, Clone)]
enum UsageReferrer {
    Schema {
        source: String,
        reference_pointer: String,
    },
    Route {
        task_id: String,
        reference_pointer: String,
    },
}

/// Find every operation that references a schema directly or transitively
/// through stored `$ref` chains (read-only).
pub fn usages(app: &App, query: &UsagesQuery) -> Result<UsagesResult, AppError> {
    let inputs = load_inputs(app)?;
    Ok(usages_in(query, &inputs.inputs()))
}

/// Pure [`usages`] over loaded rows.
#[must_use]
pub fn usages_in(query: &UsagesQuery, inputs: &QueryInputs<'_>) -> UsagesResult {
    let target_input = query.target.trim();
    let mut routes: BTreeMap<String, RouteUsageInfo> = BTreeMap::new();
    for task in inputs.tasks {
        if task.kind != TaskKind::Route {
            continue;
        }
        let Some((method, path)) = route_parts(task) else {
            continue;
        };
        let is_static_fallback = path == crate::io::pointer::STATIC_FALLBACK_PATH
            && (task.transport.as_deref()
                == Some(crate::core::discovery::Transport::StaticFallback.as_str())
                || route_payload(task).is_some_and(|payload| {
                    payload.transport == crate::core::discovery::Transport::StaticFallback
                }));
        let operation_pointer = if is_static_fallback {
            crate::io::pointer::static_fallback_pointer()
        } else {
            route_pointer(&method, &path)
        };
        routes.insert(
            task.id.clone(),
            RouteUsageInfo {
                task_id: task.id.clone(),
                operation: task.target_key.clone(),
                method,
                path,
                status: task.status.as_str().to_owned(),
                operation_pointer,
            },
        );
    }

    let mut schema_refs: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut route_refs: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut known_schemas: BTreeSet<String> = inputs
        .tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Schema)
        .map(|task| task.target_key.clone())
        .collect();

    for fragment in inputs.fragments {
        let Some(draft) = draft_of(fragment) else {
            continue;
        };
        let stored_evidence = evidence_of(fragment);
        let kept_pointers: BTreeSet<&str> = stored_evidence
            .as_ref()
            .map(|stored| {
                stored
                    .kept
                    .iter()
                    .map(|record| record.pointer.as_str())
                    .collect()
            })
            .unwrap_or_default();
        match draft {
            DraftFragment::Schema(schema) => {
                if kept_pointers.contains(schema_pointer(&schema.name).as_str()) {
                    known_schemas.insert(schema.name.clone());
                }
                let mut edges = Vec::new();
                for element in flatten_schema_fragment(&schema) {
                    if !kept_pointers.contains(element.pointer.as_str()) {
                        continue;
                    }
                    if let Some(reference) = element.ref_target.as_deref()
                        && let Some(target) = schema_name_from_pointer(reference)
                    {
                        known_schemas.insert(target.clone());
                        edges.push((target, append_token(&element.pointer, "$ref")));
                    }
                }
                schema_refs
                    .entry(schema.name.clone())
                    .or_default()
                    .extend(edges);
            }
            DraftFragment::Route(route) => {
                let task_id = fragment.task_id.clone();
                let operation_pointer = crate::io::pointer::route_fragment_pointer(&route);
                if stored_evidence.is_some() {
                    let route_info =
                        routes
                            .entry(task_id.clone())
                            .or_insert_with(|| RouteUsageInfo {
                                task_id: task_id.clone(),
                                operation: route.target_key(),
                                method: route.method.as_str().to_owned(),
                                path: route.path.clone(),
                                status: "verified".to_owned(),
                                operation_pointer: operation_pointer.clone(),
                            });
                    route_info.operation = route.target_key();
                    route_info.method = route.method.as_str().to_owned();
                    route_info.path = route.path.clone();
                    route_info.operation_pointer = operation_pointer;
                }
                let mut edges = Vec::new();
                for element in flatten_route_fragment(&route) {
                    if !kept_pointers.contains(element.pointer.as_str()) {
                        continue;
                    }
                    if let Some(reference) = element.ref_target.as_deref()
                        && let Some(target) = schema_name_from_pointer(reference)
                    {
                        known_schemas.insert(target.clone());
                        edges.push((target, append_token(&element.pointer, "$ref")));
                    }
                }
                route_refs.entry(task_id).or_default().extend(edges);
            }
        }
    }

    let candidates = schema_target_names(target_input);
    // An exact spelling wins over a case-insensitive one, so `user` never
    // resolves to a distinct `User` schema that sorts first.
    let resolved_schema = known_schemas
        .iter()
        .find(|name| candidates.iter().any(|candidate| *name == candidate))
        .or_else(|| {
            known_schemas.iter().find(|name| {
                candidates
                    .iter()
                    .any(|candidate| name.eq_ignore_ascii_case(candidate))
            })
        })
        .cloned();
    let schema = resolved_schema
        .clone()
        .unwrap_or_else(|| target_input.to_owned());
    let resolved = resolved_schema.is_some();
    let mut notes = Vec::new();
    if !resolved && !target_input.is_empty() {
        notes.push(format!("no stored schema matched {target_input:?}"));
    }

    let mut referrers: BTreeMap<String, Vec<UsageReferrer>> = BTreeMap::new();
    for (source, edges) in &schema_refs {
        for (target, reference_pointer) in edges {
            referrers
                .entry(target.clone())
                .or_default()
                .push(UsageReferrer::Schema {
                    source: source.clone(),
                    reference_pointer: reference_pointer.clone(),
                });
        }
    }
    for (task_id, edges) in &route_refs {
        for (target, reference_pointer) in edges {
            referrers
                .entry(target.clone())
                .or_default()
                .push(UsageReferrer::Route {
                    task_id: task_id.clone(),
                    reference_pointer: reference_pointer.clone(),
                });
        }
    }
    for list in referrers.values_mut() {
        list.sort_by(|left, right| match (left, right) {
            (
                UsageReferrer::Schema {
                    source: left_source,
                    reference_pointer: left_pointer,
                },
                UsageReferrer::Schema {
                    source: right_source,
                    reference_pointer: right_pointer,
                },
            ) => left_source
                .cmp(right_source)
                .then_with(|| left_pointer.cmp(right_pointer)),
            (
                UsageReferrer::Route {
                    task_id: left_task,
                    reference_pointer: left_pointer,
                },
                UsageReferrer::Route {
                    task_id: right_task,
                    reference_pointer: right_pointer,
                },
            ) => left_task
                .cmp(right_task)
                .then_with(|| left_pointer.cmp(right_pointer)),
            (UsageReferrer::Schema { .. }, UsageReferrer::Route { .. }) => std::cmp::Ordering::Less,
            (UsageReferrer::Route { .. }, UsageReferrer::Schema { .. }) => {
                std::cmp::Ordering::Greater
            }
        });
    }

    let mut visited_schemas: BTreeSet<String> = BTreeSet::new();
    let mut operation_usages: BTreeMap<String, OperationUsage> = BTreeMap::new();
    let mut depth_limited = false;
    if resolved {
        visited_schemas.insert(schema.clone());
        let mut queue: VecDeque<(String, Vec<String>, Vec<String>, usize)> = VecDeque::new();
        queue.push_back((schema.clone(), vec![schema.clone()], Vec::new(), 0));
        while let Some((current, chain, reference_path, depth)) = queue.pop_front() {
            let Some(list) = referrers.get(&current) else {
                continue;
            };
            for referrer in list {
                match referrer {
                    UsageReferrer::Route {
                        task_id,
                        reference_pointer,
                    } => {
                        let Some(info) = routes.get(task_id) else {
                            continue;
                        };
                        let mut path = Vec::with_capacity(reference_path.len() + 1);
                        path.push(reference_pointer.clone());
                        path.extend(reference_path.iter().cloned());
                        operation_usages
                            .entry(task_id.clone())
                            .or_insert_with(|| OperationUsage {
                                task_id: info.task_id.clone(),
                                operation: info.operation.clone(),
                                method: info.method.clone(),
                                path: info.path.clone(),
                                status: info.status.clone(),
                                operation_pointer: info.operation_pointer.clone(),
                                schema_chain: chain.clone(),
                                reference_path: path,
                                depth,
                            });
                    }
                    UsageReferrer::Schema {
                        source,
                        reference_pointer,
                    } => {
                        if visited_schemas.contains(source) {
                            continue;
                        }
                        if depth >= MAX_USAGE_DEPTH {
                            depth_limited = true;
                            continue;
                        }
                        visited_schemas.insert(source.clone());
                        let mut next_chain = Vec::with_capacity(chain.len() + 1);
                        next_chain.push(source.clone());
                        next_chain.extend(chain.iter().cloned());
                        let mut next_path = Vec::with_capacity(reference_path.len() + 1);
                        next_path.push(reference_pointer.clone());
                        next_path.extend(reference_path.iter().cloned());
                        queue.push_back((source.clone(), next_chain, next_path, depth + 1));
                    }
                }
            }
        }
    }
    if depth_limited {
        notes.push(format!(
            "traversal stopped at the {MAX_USAGE_DEPTH}-hop nesting cap"
        ));
    }

    let mut operations: Vec<OperationUsage> = operation_usages.into_values().collect();
    operations.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.method.cmp(&right.method))
            .then_with(|| left.task_id.cmp(&right.task_id))
    });
    let total = operations.len();
    let offset = query.offset.min(total);
    let page: Vec<OperationUsage> = operations.into_iter().skip(offset).collect();
    let (operations, truncated) = take_bounded(page, query.limit.max(1));
    UsagesResult {
        target: target_input.to_owned(),
        schema,
        resolved,
        returned: operations.len(),
        operations,
        total,
        offset,
        truncated,
        depth_limit: MAX_USAGE_DEPTH,
        notes,
    }
}

// ---------------------------------------------------------------------------
