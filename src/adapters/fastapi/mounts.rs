//! Router prefix graph construction and mount/dependency propagation.

use super::*;

// ---------------------------------------------------------------------------
// Mount propagation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct NodeId {
    pub(super) file: usize,
    pub(super) router: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Mount {
    pub(super) prefix: String,
    pub(super) resolved: bool,
    /// Whether every `include_in_schema` flag along the mount path (router
    /// constructors and `include_router` calls) is true. FastAPI hides a
    /// route when any of them is false.
    pub(super) include_in_schema: bool,
}

pub(super) fn join_route_paths(prefix: &str, path: &str) -> String {
    if path.is_empty() {
        return prefix.to_owned();
    }
    if prefix.is_empty() || prefix == "/" {
        return path.to_owned();
    }
    let base = prefix.trim_end_matches('/');
    if path == "/" {
        format!("{base}/")
    } else if path.starts_with('/') {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
    }
}

/// One `include_router` mount edge: the child router, the include prefix
/// (`None` when dynamic), the include-level dependencies, and the
/// `include_in_schema` argument (`None` when absent or not static).
pub(super) type MountEdge = (NodeId, Option<String>, Vec<String>, Option<bool>);

pub(super) struct PrefixGraph {
    /// Parent router -> mount edges.
    pub(super) edges: Vec<Vec<MountEdge>>,
    pub(super) seeds: Vec<(NodeId, String, bool)>,
    pub(super) nodes: Vec<NodeId>,
}

pub(super) fn build_prefix_graph(
    files: &[ParsedFile],
    modules: &ModuleIndex,
) -> (PrefixGraph, Vec<AdapterExclusion>) {
    let mut nodes = Vec::new();
    for (file_idx, file) in files.iter().enumerate() {
        for router_idx in 0..file.routers.len() {
            nodes.push(NodeId {
                file: file_idx,
                router: router_idx,
            });
        }
    }
    let mut edges: Vec<Vec<MountEdge>> = vec![Vec::new(); nodes.len()];
    let mut seeds: Vec<(NodeId, String, bool)> = Vec::new();
    let mut exclusions: Vec<AdapterExclusion> = Vec::new();
    let node_index: HashMap<(usize, usize), usize> = nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| ((node.file, node.router), idx))
        .collect();
    for node in &nodes {
        if files[node.file].routers[node.router].kind == RouterKind::App {
            seeds.push((node.clone(), String::new(), true));
        }
    }
    for (file_idx, file) in files.iter().enumerate() {
        for include in &file.includes {
            let owner = resolve_router_ref(files, modules, file_idx, &include.owner);
            let target = resolve_router_ref(files, modules, file_idx, &include.target);
            let prefix = match &include.prefix {
                PrefixValue::Static(prefix) => Some(prefix.clone()),
                PrefixValue::Dynamic => None,
            };
            let Some(target) = target else {
                // The included router cannot be resolved: report the known
                // mount and move on.
                let known = prefix.clone().unwrap_or_default();
                exclusions.push(AdapterExclusion::new(
                    Method::Get,
                    exclusion_path_for_prefix(&known),
                    REASON_ROUTER_UNRESOLVED,
                ));
                continue;
            };
            match owner {
                Some(owner) => {
                    let owner_idx = node_index[&(owner.0, owner.1)];
                    edges[owner_idx].push((
                        NodeId {
                            file: target.0,
                            router: target.1,
                        },
                        prefix,
                        include.dependencies.clone(),
                        include.include_in_schema,
                    ));
                }
                None => {
                    // Unknown parent: fail closed at the known prefix.
                    seeds.push((
                        NodeId {
                            file: target.0,
                            router: target.1,
                        },
                        prefix.clone().unwrap_or_default(),
                        false,
                    ));
                }
            }
        }
    }
    (
        PrefixGraph {
            edges,
            seeds,
            nodes,
        },
        exclusions,
    )
}

pub(super) fn exclusion_path_for_prefix(prefix: &str) -> String {
    join_route_paths(prefix, UNRESOLVED_PREFIX_SEGMENT)
}

/// Propagate mount prefixes from roots over the router graph.
pub(super) fn propagate_mounts(files: &[ParsedFile], graph: &PrefixGraph) -> Vec<Vec<Mount>> {
    let index: HashMap<(usize, usize), usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| ((node.file, node.router), idx))
        .collect();
    let mut mounts: Vec<Vec<Mount>> = vec![Vec::new(); graph.nodes.len()];
    let mut visits = 0usize;

    #[allow(clippy::too_many_arguments)]
    fn walk(
        files: &[ParsedFile],
        graph: &PrefixGraph,
        index: &HashMap<(usize, usize), usize>,
        node_idx: usize,
        prefix: &str,
        resolved: bool,
        include_in_schema: bool,
        depth: usize,
        visiting: &mut HashSet<usize>,
        mounts: &mut Vec<Vec<Mount>>,
        visits: &mut usize,
    ) {
        if depth > MAX_MOUNT_DEPTH || *visits > MAX_PROPAGATION_VISITS {
            push_mount(
                &mut mounts[node_idx],
                Mount {
                    prefix: prefix.to_owned(),
                    resolved: false,
                    include_in_schema,
                },
            );
            return;
        }
        *visits += 1;
        push_mount(
            &mut mounts[node_idx],
            Mount {
                prefix: prefix.to_owned(),
                resolved,
                include_in_schema,
            },
        );
        let node = &graph.nodes[node_idx];
        let own_prefix = &files[node.file].routers[node.router].prefix;
        let own_known = own_prefix.known();
        for (child, edge_prefix, _, edge_include) in &graph.edges[node_idx] {
            let child_idx = index[&(child.file, child.router)];
            let child_prefix = match edge_prefix {
                Some(edge) => join_route_paths(&join_route_paths(prefix, own_known), edge),
                None => join_route_paths(prefix, own_known),
            };
            let child_resolved = resolved && edge_prefix.is_some() && own_prefix.is_static();
            let child_include = include_in_schema
                && edge_include.unwrap_or(true)
                && files[child.file].routers[child.router]
                    .include_in_schema
                    .unwrap_or(true);
            if child_prefix.len() > MAX_PREFIX_BYTES {
                // Truncate on a character boundary: the prefix can contain
                // multi-byte characters and slicing at a fixed byte would
                // panic inside one.
                let mut cut = MAX_PREFIX_BYTES;
                while cut > 0 && !child_prefix.is_char_boundary(cut) {
                    cut -= 1;
                }
                push_mount(
                    &mut mounts[child_idx],
                    Mount {
                        prefix: child_prefix[..cut].to_owned(),
                        resolved: false,
                        include_in_schema: child_include,
                    },
                );
                continue;
            }
            if !visiting.insert(child_idx) {
                push_mount(
                    &mut mounts[child_idx],
                    Mount {
                        prefix: child_prefix,
                        resolved: false,
                        include_in_schema: child_include,
                    },
                );
                continue;
            }
            walk(
                files,
                graph,
                index,
                child_idx,
                &child_prefix,
                child_resolved,
                child_include,
                depth + 1,
                visiting,
                mounts,
                visits,
            );
            visiting.remove(&child_idx);
        }
    }

    for (seed_node, seed_prefix, seed_resolved) in &graph.seeds {
        let node_idx = index[&(seed_node.file, seed_node.router)];
        let seed_include = files[seed_node.file].routers[seed_node.router]
            .include_in_schema
            .unwrap_or(true);
        let mut visiting = HashSet::new();
        visiting.insert(node_idx);
        walk(
            files,
            graph,
            &index,
            node_idx,
            seed_prefix,
            *seed_resolved,
            seed_include,
            0,
            &mut visiting,
            &mut mounts,
            &mut visits,
        );
    }

    for node_mounts in mounts.iter_mut() {
        if node_mounts.is_empty() {
            // A router that is never mounted is never served at the root:
            // fail closed instead of guessing.
            node_mounts.push(Mount {
                prefix: String::new(),
                resolved: false,
                include_in_schema: true,
            });
        }
        node_mounts.sort();
        node_mounts.dedup();
        if node_mounts.len() > MAX_MOUNTS_PER_ROUTER {
            node_mounts.truncate(MAX_MOUNTS_PER_ROUTER);
            node_mounts.push(Mount {
                prefix: String::new(),
                resolved: false,
                include_in_schema: true,
            });
            node_mounts.sort();
            node_mounts.dedup();
        }
    }
    mounts
}

/// Union of router-level and include-level dependencies inherited by every
/// router along the mount graph.
///
/// Sets only grow and are bounded by the dependencies declared in the tree, so
/// the fixpoint terminates even with mount cycles; the iteration cap is a
/// belt-and-braces bound.
pub(super) fn propagate_dependencies(
    files: &[ParsedFile],
    graph: &PrefixGraph,
) -> Vec<Vec<String>> {
    let index: HashMap<(usize, usize), usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| ((node.file, node.router), idx))
        .collect();
    let mut deps: Vec<BTreeSet<String>> = graph
        .nodes
        .iter()
        .map(|node| {
            files[node.file].routers[node.router]
                .dependencies
                .iter()
                .cloned()
                .collect()
        })
        .collect();
    let max_rounds = graph.nodes.len().saturating_mul(2).max(1);
    for _ in 0..max_rounds {
        let mut changed = false;
        for (parent_idx, edges) in graph.edges.iter().enumerate() {
            for (child, _, edge_deps, _) in edges {
                let child_idx = index[&(child.file, child.router)];
                let incoming: Vec<String> = deps[parent_idx]
                    .iter()
                    .chain(edge_deps.iter())
                    .cloned()
                    .collect();
                for dep in incoming {
                    if deps[child_idx].insert(dep) {
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    deps.into_iter()
        .map(|set| set.into_iter().collect())
        .collect()
}

pub(super) fn push_mount(mounts: &mut Vec<Mount>, mount: Mount) {
    if !mounts.contains(&mount) {
        mounts.push(mount);
    }
}
