//! Mount target resolution, prefix propagation, and cycle/budget exclusions.

use super::*;

impl<'a> Resolver<'a> {
    pub(super) fn resolve_mount_target(
        &mut self,
        file: usize,
        target: &MountTarget,
        depth: usize,
    ) -> ResolveOutcome {
        match target {
            MountTarget::Ident(name) => {
                let outcome = self.resolve_local(file, name, depth);
                match outcome {
                    ResolveOutcome::NotRouter
                        if !self.models[file].analysis.decls.contains_key(name)
                            && routerish_name(name) =>
                    {
                        ResolveOutcome::Unresolved
                    }
                    other => other,
                }
            }
            MountTarget::Call { callee } => {
                let outcome = self.resolve_local(file, callee, depth);
                match outcome {
                    ResolveOutcome::NotRouter if routerish_name(callee) => {
                        ResolveOutcome::Unresolved
                    }
                    other => other,
                }
            }
            MountTarget::Require { specifier, prop } => {
                let Some(target) =
                    resolve_module_path(self.by_path, &self.files[file].rel, specifier)
                else {
                    return ResolveOutcome::Unresolved;
                };
                self.resolve_export(target, prop.as_deref().unwrap_or("default"), depth + 1)
            }
            MountTarget::Member { base, prop } => {
                if let Some(binding) = self.models[file].imports.get(base).cloned() {
                    match binding.imported {
                        ImportedName::Namespace => {
                            let Some(target) = resolve_module_path(
                                self.by_path,
                                &self.files[file].rel,
                                &binding.specifier,
                            ) else {
                                return ResolveOutcome::Unresolved;
                            };
                            return self.resolve_export(target, prop, depth + 1);
                        }
                        _ => {
                            return match self.resolve_import(file, base, depth) {
                                ResolveOutcome::NotRouter => ResolveOutcome::Unresolved,
                                other => other,
                            };
                        }
                    }
                }
                match self.resolve_local(file, base, depth) {
                    ResolveOutcome::Unresolved => ResolveOutcome::Unresolved,
                    _ => ResolveOutcome::NotRouter,
                }
            }
            MountTarget::Unknown { router_ish } => {
                if *router_ish {
                    ResolveOutcome::Unresolved
                } else {
                    ResolveOutcome::NotRouter
                }
            }
        }
    }

    pub(super) fn resolve_mounts(&mut self) -> (Vec<MountEdge>, Vec<AdapterExclusion>) {
        let mut edges: BTreeSet<MountEdge> = BTreeSet::new();
        let mut unresolved = Vec::new();
        for file in 0..self.files.len() {
            let mounts = self.models[file].scan.mounts.clone();
            for mount in mounts {
                let parents = match self.resolve_local(file, &mount.parent, 0) {
                    ResolveOutcome::Nodes(nodes) => nodes,
                    ResolveOutcome::NotRouter | ResolveOutcome::Unresolved => continue,
                };
                match self.resolve_mount_target(file, &mount.target, 0) {
                    ResolveOutcome::Nodes(children) => {
                        for parent in &parents {
                            for child in &children {
                                edges.insert(MountEdge {
                                    parent: parent.clone(),
                                    child: child.clone(),
                                    prefix: mount.prefix.clone(),
                                });
                            }
                        }
                    }
                    ResolveOutcome::Unresolved => {
                        let (method, path, reason) = exclusion_for_mount(&mount.prefix);
                        unresolved.push(AdapterExclusion::new(method, path, reason));
                    }
                    ResolveOutcome::NotRouter => {}
                }
            }
        }
        (edges.into_iter().collect(), unresolved)
    }

    pub(super) fn is_app_node(&self, node: &NodeId) -> bool {
        matches!(
            self.models[node.file].analysis.decls.get(&node.name),
            Some(DeclKind::App)
        )
    }

    /// Local names that are exported directly or reachable from an exported
    /// factory (per file).
    pub(super) fn compute_exported_nodes(&mut self) -> Vec<HashSet<String>> {
        let mut out: Vec<HashSet<String>> = self
            .models
            .iter()
            .map(|model| model.exports.exported_locals.clone())
            .collect();
        let mut unresolved_factory_export = vec![false; self.files.len()];
        for (file, unresolved_flag) in unresolved_factory_export.iter_mut().enumerate() {
            let mut export_names: Vec<String> =
                self.models[file].exports.named.keys().cloned().collect();
            export_names.sort();
            if self.models[file].exports.default.is_some()
                && !export_names.iter().any(|name| name == "default")
            {
                export_names.push("default".to_owned());
            }
            for name in export_names {
                let binding = if name == "default" {
                    self.models[file]
                        .exports
                        .default
                        .clone()
                        .or_else(|| self.models[file].exports.named.get("default").cloned())
                } else {
                    self.models[file].exports.named.get(&name).cloned()
                };
                match self.resolve_export(file, &name, 0) {
                    ResolveOutcome::Nodes(nodes) => {
                        for node in nodes {
                            out[node.file].insert(node.name);
                        }
                    }
                    ResolveOutcome::Unresolved
                        if matches!(
                            binding,
                            Some(
                                ExportBinding::Local(_)
                                    | ExportBinding::Inline(_)
                                    | ExportBinding::ReExport { .. }
                            )
                        ) =>
                    {
                        // An exported value we cannot resolve might be any
                        // local router: fail every router in the file closed
                        // rather than emit unprefixed paths.
                        *unresolved_flag = true;
                    }
                    ResolveOutcome::Unresolved | ResolveOutcome::NotRouter => {}
                }
            }
        }
        for (file, unresolved) in unresolved_factory_export.into_iter().enumerate() {
            if !unresolved {
                continue;
            }
            for (name, kind) in &self.models[file].analysis.decls {
                if *kind == DeclKind::Router {
                    out[file].insert(name.clone());
                }
            }
        }
        out
    }

    pub(super) fn propagate_prefixes(
        &self,
        edges: &[MountEdge],
        exported_nodes: &[HashSet<String>],
    ) -> MountPropagation {
        let mut nodes: BTreeSet<NodeId> = BTreeSet::new();
        let mut incoming_count: HashMap<NodeId, usize> = HashMap::new();
        let mut outgoing: BTreeMap<NodeId, Vec<(NodeId, Prefix)>> = BTreeMap::new();
        for edge in edges {
            nodes.insert(edge.parent.clone());
            nodes.insert(edge.child.clone());
            if edge.parent == edge.child {
                continue;
            }
            *incoming_count.entry(edge.child.clone()).or_insert(0) += 1;
            outgoing
                .entry(edge.parent.clone())
                .or_default()
                .push((edge.child.clone(), edge.prefix.clone()));
        }
        let mut roots = Vec::new();
        for node in &nodes {
            if incoming_count.get(node).copied().unwrap_or(0) > 0 {
                continue;
            }
            let exported = exported_nodes
                .get(node.file)
                .is_some_and(|names| names.contains(&node.name));
            if self.is_app_node(node) || !exported {
                roots.push(node.clone());
            }
        }
        let mut propagation =
            propagate_mount_prefixes(&outgoing, &roots, MOUNT_PREFIX_BUDGET, MAX_MOUNT_PREFIXES);
        propagation.incoming = nodes
            .into_iter()
            .filter(|node| incoming_count.get(node).copied().unwrap_or(0) > 0)
            .collect();
        propagation
    }

    pub(super) fn fail_closed_nodes(
        &self,
        edges: &[MountEdge],
        propagation: &MountPropagation,
        exported_nodes: &[HashSet<String>],
    ) -> HashSet<NodeId> {
        let mut nodes: BTreeSet<NodeId> = BTreeSet::new();
        for (file, model) in self.models.iter().enumerate() {
            for (name, kind) in &model.analysis.decls {
                if matches!(kind, DeclKind::App | DeclKind::Router | DeclKind::Function) {
                    nodes.insert(NodeId {
                        file,
                        name: name.clone(),
                    });
                }
            }
            for name in &model.scan.synthetic_routers {
                nodes.insert(NodeId {
                    file,
                    name: name.clone(),
                });
            }
        }
        for edge in edges {
            nodes.insert(edge.parent.clone());
            nodes.insert(edge.child.clone());
        }
        let has_prefix = |node: &NodeId| {
            propagation
                .prefixes
                .get(node)
                .is_some_and(|set| !set.is_empty())
        };
        let mut fail_closed: HashSet<NodeId> = HashSet::new();
        for node in &nodes {
            // An application is an entry point even when it is returned from
            // an exported factory (`export function createApp() { ... }`).
            if !self.is_app_node(node)
                && !has_prefix(node)
                && exported_nodes
                    .get(node.file)
                    .is_some_and(|names| names.contains(&node.name))
            {
                fail_closed.insert(node.clone());
            }
        }
        loop {
            let mut changed = false;
            for edge in edges {
                if fail_closed.contains(&edge.parent)
                    && !has_prefix(&edge.child)
                    && fail_closed.insert(edge.child.clone())
                {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        fail_closed
    }
}

/// Return-expression range for a `return` at `from`: `(start, end, next)`.
pub(super) fn return_expr_range(masked: &str, from: usize, end: usize) -> (usize, usize, usize) {
    let bytes = masked.as_bytes();
    let mut i = skip_ws(masked, from);
    let start = i;
    let mut depth = 0i32;
    while i < end {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b';' if depth == 0 => break,
            b'\n' | b'\r' if depth == 0 => {
                let next = skip_ws(masked, i + 1);
                let continues = bytes.get(next).is_some_and(|byte| {
                    matches!(
                        *byte,
                        b'.' | b'?'
                            | b'+'
                            | b'-'
                            | b'*'
                            | b'/'
                            | b'|'
                            | b'&'
                            | b','
                            | b')'
                            | b']'
                            | b'}'
                    )
                });
                if !continues {
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    (
        start,
        i,
        if bytes.get(i) == Some(&b';') {
            i + 1
        } else {
            i
        },
    )
}

/// Why a mount prefix was not recorded for a router.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum MountIssue {
    PrefixTooLong,
    PrefixBudgetExhausted,
    PrefixLimitExceeded,
    CyclicMount,
}

#[derive(Debug, Default)]
pub(super) struct MountPropagation {
    pub(super) prefixes: HashMap<NodeId, BTreeSet<Prefix>>,
    /// Nodes that are the child of at least one mount edge: they must never
    /// fall back to the root when prefix propagation produced nothing.
    pub(super) incoming: HashSet<NodeId>,
    /// Every dropped mount prefix with its reason, so nothing is silent.
    pub(super) issues: BTreeSet<(NodeId, MountIssue, Prefix)>,
}

/// Propagate mount prefixes from `roots` through `outgoing`.
///
/// Expansion is path-aware: a child already on the current mount chain is a
/// cycle and is not expanded again (otherwise a router cycle reachable from an
/// app would manufacture `/x/b/a/b/a/...` phantom operations). Prefixes are
/// capped per node and a global budget bounds total work; every dropped prefix
/// is recorded in [`MountPropagation::issues`] instead of being silent.
pub(super) fn propagate_mount_prefixes(
    outgoing: &BTreeMap<NodeId, Vec<(NodeId, Prefix)>>,
    roots: &[NodeId],
    budget: usize,
    max_prefixes: usize,
) -> MountPropagation {
    let mut propagation = MountPropagation::default();
    let mut queue: VecDeque<(NodeId, Vec<NodeId>)> = VecDeque::new();
    for root in roots {
        if propagation
            .prefixes
            .entry(root.clone())
            .or_default()
            .insert(Prefix::Static(String::new()))
        {
            queue.push_back((root.clone(), vec![root.clone()]));
        }
    }
    let mut budget = budget;
    while let Some((node, path)) = queue.pop_front() {
        let Some(parent_prefixes) = propagation.prefixes.get(&node).cloned() else {
            continue;
        };
        let edges = outgoing.get(&node).cloned().unwrap_or_default();
        for (child, edge_prefix) in edges {
            for parent_prefix in &parent_prefixes {
                let attempted = combine_prefix(parent_prefix, &edge_prefix);
                if let Some(combined) = &attempted
                    && propagation
                        .prefixes
                        .get(&child)
                        .is_some_and(|set| set.contains(combined))
                {
                    continue; // already discovered through another path
                }
                if path.contains(&child) {
                    propagation.issues.insert((
                        child.clone(),
                        MountIssue::CyclicMount,
                        attempted.unwrap_or_else(|| parent_prefix.clone()),
                    ));
                    continue;
                }
                if budget == 0 {
                    propagation.issues.insert((
                        child.clone(),
                        MountIssue::PrefixBudgetExhausted,
                        attempted.unwrap_or_else(|| parent_prefix.clone()),
                    ));
                    continue;
                }
                let Some(combined) = attempted else {
                    propagation.issues.insert((
                        child.clone(),
                        MountIssue::PrefixTooLong,
                        parent_prefix.clone(),
                    ));
                    continue;
                };
                let set = propagation.prefixes.entry(child.clone()).or_default();
                if set.len() >= max_prefixes && !set.contains(&combined) {
                    propagation.issues.insert((
                        child.clone(),
                        MountIssue::PrefixLimitExceeded,
                        combined,
                    ));
                    continue;
                }
                if set.insert(combined.clone()) {
                    budget = budget.saturating_sub(1);
                    let mut child_path = path.clone();
                    child_path.push(child.clone());
                    queue.push_back((child.clone(), child_path));
                }
            }
        }
    }
    propagation
}

pub(super) fn mount_issue_reason(issue: MountIssue) -> &'static str {
    match issue {
        MountIssue::PrefixTooLong => "mount_prefix_too_long",
        MountIssue::PrefixBudgetExhausted => "mount_prefix_budget_exhausted",
        MountIssue::PrefixLimitExceeded => "mount_prefix_limit_exceeded",
        MountIssue::CyclicMount => "mounted_router_cycle",
    }
}

/// Exclusion for a mount prefix that was dropped, keeping the known prefix in
/// the reported path (`/api/<mounted-router-unresolved>`).
pub(super) fn mount_issue_exclusion(issue: MountIssue, prefix: &Prefix) -> AdapterExclusion {
    let (method, path, _) = exclusion_for_mount(prefix);
    AdapterExclusion::new(method, path, mount_issue_reason(issue))
}
