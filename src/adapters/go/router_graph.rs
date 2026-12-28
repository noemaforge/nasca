//! Router binding union-find graph, initialization, and callback resolution.

use super::*;

// Router graph: bindings, mounts and composed prefixes
// ---------------------------------------------------------------------------

/// Identity of one router binding: a variable, parameter or package-level
/// value declared at a byte offset in a file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct BindingId {
    pub(super) file: usize,
    pub(super) offset: usize,
    pub(super) name: String,
}

impl BindingId {
    pub(super) fn new(file: usize, offset: usize, name: impl Into<String>) -> Self {
        Self {
            file,
            offset,
            name: name.into(),
        }
    }
}

/// What a router expression statically resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RouterTarget {
    /// An existing router binding.
    Node(BindingId),
    /// A freshly created router (`chi.NewRouter()`, `http.NewServeMux()`)
    /// with no routes registered inside the expression itself.
    Fresh,
    /// Not statically resolvable.
    Unresolved,
}

/// What a registration call's receiver statically resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ReceiverOutcome {
    /// A router binding (variable, parameter, or struct field).
    Router(BindingId),
    /// Definitely not a router receiver (method call, non-router type, ...):
    /// not a registration and not an exclusion.
    NotRouter,
    /// A selector that could be a router field but cannot be resolved:
    /// reported fail-closed as a `router_unresolved` exclusion.
    Unresolved,
}

#[derive(Debug, Clone, Default)]
pub(super) struct RouterInfo {
    /// Incoming prefix edges `(parent router, mount prefix)`.
    pub(super) edges: Vec<(BindingId, String)>,
    /// Created as a router and never mounted under another one.
    pub(super) is_root: bool,
    /// Referenced as a mount target (so it must never be rooted implicitly).
    pub(super) targeted: bool,
    /// Mount prefixes that could not be resolved for this router.
    unresolved_mounts: BTreeSet<String>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct PrefixOutcome {
    pub(super) prefixes: BTreeSet<String>,
    pub(super) fail_closed: bool,
}

pub(super) struct RouterGraph<'a> {
    pub(super) files: &'a [ParsedFile],
    pub(super) module_path: Option<String>,
    pub(super) parent: HashMap<BindingId, BindingId>,
    pub(super) info: HashMap<BindingId, RouterInfo>,
    applied: HashSet<BindingId>,
    factory_memo: HashMap<(usize, usize), RouterTarget>,
    pub(super) prefix_memo: HashMap<BindingId, PrefixOutcome>,
    pub(super) prefix_visiting: HashSet<BindingId>,
    pub(super) budget: usize,
    /// Mounts that could not be resolved, at their known prefix.
    pub(super) unresolved_mount_exclusions: BTreeSet<String>,
    /// Route prefixes whose path argument was dynamic or invalid.
    pub(super) dynamic_prefix_exclusions: Vec<(BindingId, String, &'static str)>,
    /// Prefixes dropped by the per-router or global expansion cap, with the
    /// stable exclusion reason.
    pub(super) prefix_limit_exclusions: BTreeSet<(String, &'static str)>,
}

pub(super) const MAX_ROUTER_DEPTH: usize = 8;
pub(super) const MAX_PREFIXES_PER_ROUTER: usize = 16;
const PREFIX_BUDGET: usize = 4096;

/// Prefix budget for this process (a test hook can lower it).
fn prefix_budget() -> usize {
    #[cfg(test)]
    {
        if let Some(budget) = TEST_PREFIX_BUDGET.with(std::cell::Cell::get) {
            return budget;
        }
    }
    PREFIX_BUDGET
}

#[cfg(test)]
thread_local! {
    pub(super) static TEST_PREFIX_BUDGET: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

impl<'a> RouterGraph<'a> {
    pub(super) fn new(files: &'a [ParsedFile], module_path: Option<String>) -> Self {
        Self {
            files,
            module_path,
            parent: HashMap::new(),
            info: HashMap::new(),
            applied: HashSet::new(),
            factory_memo: HashMap::new(),
            prefix_memo: HashMap::new(),
            prefix_visiting: HashSet::new(),
            budget: prefix_budget(),
            unresolved_mount_exclusions: BTreeSet::new(),
            dynamic_prefix_exclusions: Vec::new(),
            prefix_limit_exclusions: BTreeSet::new(),
        }
    }

    pub(super) fn find(&mut self, id: &BindingId) -> BindingId {
        let mut current = id.clone();
        let mut path = Vec::new();
        while let Some(next) = self.parent.get(&current) {
            if next == &current {
                break;
            }
            path.push(current.clone());
            current = next.clone();
        }
        for node in path {
            self.parent.insert(node, current.clone());
        }
        current
    }

    fn union(&mut self, left: &BindingId, right: &BindingId) -> BindingId {
        let left_root = self.find(left);
        let right_root = self.find(right);
        if left_root == right_root {
            return right_root;
        }
        self.parent.insert(left_root.clone(), right_root.clone());
        let old = self.info.remove(&left_root).unwrap_or_default();
        let merged = self.info.entry(right_root.clone()).or_default();
        merged.edges.extend(old.edges);
        merged.is_root |= old.is_root;
        merged.targeted |= old.targeted;
        merged.unresolved_mounts.extend(old.unresolved_mounts);
        right_root
    }

    fn ensure(&mut self, id: &BindingId) -> BindingId {
        let root = self.find(id);
        self.info.entry(root.clone()).or_default();
        root
    }

    /// Resolve a simple identifier at `use_offset` to its binding, searching
    /// the enclosing function first, then the file, then the package.
    pub(super) fn resolve_binding(
        &mut self,
        file: usize,
        name: &str,
        use_offset: usize,
    ) -> Option<BindingId> {
        let parsed = &self.files[file];
        let use_depth = brace_depth_at(parsed.masked(), use_offset);
        let local = parsed
            .bindings
            .iter()
            .filter(|event| {
                event.name == name
                    && event.offset <= use_offset
                    && use_offset < event.scope_end
                    && event.depth <= use_depth
            })
            .max_by_key(|event| event.offset);
        if let Some(event) = local {
            return Some(BindingId::new(file, event.offset, name));
        }
        if let Some(var) = parsed.top_vars.iter().find(|var| var.name == name) {
            return Some(BindingId::new(file, var.offset, name));
        }
        let dir = parent_dir(&parsed.rel);
        for (other_file, other) in self.files.iter().enumerate() {
            if other_file == file
                || parent_dir(&other.rel) != dir
                || other.package != parsed.package
            {
                continue;
            }
            if let Some(var) = other.top_vars.iter().find(|var| var.name == name) {
                return Some(BindingId::new(other_file, var.offset, name));
            }
        }
        None
    }

    /// Apply every static initializer once: aliases union their routers and
    /// router constructors mark a root.
    pub(super) fn apply_all_inits(&mut self) {
        let mut inits: Vec<(BindingId, usize, usize)> = Vec::new();
        for (file_index, file) in self.files.iter().enumerate() {
            for event in &file.bindings {
                if let Some((start, end)) = event.init {
                    inits.push((
                        BindingId::new(file_index, event.offset, &event.name),
                        start,
                        end,
                    ));
                }
            }
            for var in &file.top_vars {
                if let Some((start, end)) = var.init {
                    inits.push((
                        BindingId::new(file_index, var.offset, &var.name),
                        start,
                        end,
                    ));
                }
            }
        }
        inits.sort_by(|left, right| left.0.cmp(&right.0));
        for (binding, start, end) in inits {
            self.apply_init(&binding, start, end);
        }
    }

    fn apply_init(&mut self, binding: &BindingId, start: usize, end: usize) {
        if !self.applied.insert(binding.clone()) {
            return;
        }
        let target = self.resolve_router_expr(binding.file, start, end, 0, &mut HashSet::new());
        match target {
            RouterTarget::Node(node) => {
                self.union(binding, &node);
            }
            RouterTarget::Fresh => {
                let root = self.ensure(binding);
                self.info.entry(root).or_default().is_root = true;
            }
            RouterTarget::Unresolved => {}
        }
    }

    /// Static resolution of a router expression.
    fn resolve_router_expr(
        &mut self,
        file: usize,
        start: usize,
        end: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> RouterTarget {
        if depth > MAX_ROUTER_DEPTH {
            return RouterTarget::Unresolved;
        }
        let masked = self.files[file].masked().to_owned();
        let (start, end) = trim_range(&masked, start, end);
        if start >= end {
            return RouterTarget::Unresolved;
        }
        let mut text = masked[start..end].trim();
        while text.starts_with('(') && text.ends_with(')') {
            text = text[1..text.len() - 1].trim();
        }
        if text.starts_with("func") {
            return RouterTarget::Unresolved;
        }
        if let Some(rest) = text.strip_prefix('&') {
            let offset = end - rest.len();
            return self.resolve_router_expr(file, offset, end, depth + 1, visiting);
        }
        let bytes = text.as_bytes();
        let Some((first, first_end)) = ident_at(text, 0) else {
            return RouterTarget::Unresolved;
        };
        let after_first = skip_ws(text, first_end);
        if bytes.get(after_first) == Some(&b'.') {
            let second_start = skip_ws(text, after_first + 1);
            let Some((second, second_end)) = ident_at(text, second_start) else {
                return RouterTarget::Unresolved;
            };
            let after_second = skip_ws(text, second_end);
            let is_call = bytes.get(after_second) == Some(&b'(');
            if first == "chi" && second == "NewRouter" {
                return RouterTarget::Fresh;
            }
            if first == "http" && matches!(second, "NewServeMux" | "DefaultServeMux") {
                return RouterTarget::Fresh;
            }
            if matches!(second, "With" | "Group") && is_call {
                return self
                    .resolve_binding(file, first, start)
                    .map_or(RouterTarget::Unresolved, RouterTarget::Node);
            }
            if is_call {
                let dir = self.import_dir(file, first);
                if let Some(dir) = dir {
                    return self.resolve_package_member(&dir, second, depth + 1, visiting);
                }
                return RouterTarget::Unresolved;
            }
            let dir = self.import_dir(file, first);
            if let Some(dir) = dir {
                return self.resolve_package_member(&dir, second, depth + 1, visiting);
            }
            return RouterTarget::Unresolved;
        }
        if bytes.get(after_first) == Some(&b'(') {
            // Local function call: `NewRouter()`.
            let func = self.files[file]
                .funcs
                .iter()
                .find(|func| func.name.as_deref() == Some(first) && func.receiver.is_none())
                .cloned();
            if let Some(func) = func {
                return self.analyze_function(&func, depth + 1, visiting);
            }
            return RouterTarget::Unresolved;
        }
        self.resolve_binding(file, first, start)
            .map_or(RouterTarget::Unresolved, RouterTarget::Node)
    }

    /// Directory (repo-relative, `.` for the root) an import alias refers to.
    pub(super) fn import_dir(&self, file: usize, alias: &str) -> Option<String> {
        let import_path = self.files[file].imports.get(alias)?;
        self.dir_for_import_path(import_path)
    }

    fn dir_for_import_path(&self, import_path: &str) -> Option<String> {
        dir_for_import_path(self.files, self.module_path.as_deref(), import_path)
    }

    fn resolve_package_member(
        &mut self,
        dir: &str,
        name: &str,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> RouterTarget {
        if depth > MAX_ROUTER_DEPTH {
            return RouterTarget::Unresolved;
        }
        let files: Vec<usize> = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| parent_dir(&file.rel) == dir)
            .map(|(index, _)| index)
            .collect();
        for file_index in &files {
            if let Some(var) = self.files[*file_index]
                .top_vars
                .iter()
                .find(|var| var.name == name)
            {
                return RouterTarget::Node(BindingId::new(*file_index, var.offset, name));
            }
        }
        for file_index in &files {
            if let Some(func) = self.files[*file_index]
                .funcs
                .iter()
                .find(|func| func.name.as_deref() == Some(name) && func.receiver.is_none())
            {
                return self.analyze_function(&func.clone(), depth + 1, visiting);
            }
        }
        RouterTarget::Unresolved
    }

    /// Resolve what a factory function statically returns.
    fn analyze_function(
        &mut self,
        func: &FuncDecl,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> RouterTarget {
        let key = (func.file, func.start);
        if let Some(target) = self.factory_memo.get(&key) {
            return target.clone();
        }
        if !visiting.insert(key) {
            return RouterTarget::Unresolved;
        }
        let target = self.compute_function_return(func, depth, visiting);
        visiting.remove(&key);
        self.factory_memo.insert(key, target.clone());
        target
    }

    fn compute_function_return(
        &mut self,
        func: &FuncDecl,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> RouterTarget {
        let (Some(open), Some(close)) = (func.body_open, func.body_close) else {
            return RouterTarget::Unresolved;
        };
        let masked = self.files[func.file].masked().to_owned();
        let body = &masked[open + 1..close];
        let mut results: Vec<RouterTarget> = Vec::new();
        let mut i = 0usize;
        while let Some(offset) = body[i..].find("return") {
            let start = i + offset;
            if !word_boundary(body, start, "return") {
                i = start + "return".len();
                continue;
            }
            let expr_start = skip_ws(body, start + "return".len());
            if expr_start >= body.len() || body.as_bytes()[expr_start] == b'\n' {
                i = expr_start;
                continue;
            }
            let expr_end = expression_end(body, expr_start);
            results.push(self.resolve_router_expr(
                func.file,
                open + 1 + expr_start,
                open + 1 + expr_end,
                depth + 1,
                visiting,
            ));
            i = expr_end;
        }
        results.dedup();
        match results.as_slice() {
            [target] => target.clone(),
            _ => RouterTarget::Unresolved,
        }
    }

    /// Process Route/Group closures and Mount calls into prefix edges.
    pub(super) fn prepare_prefix_calls(&mut self, calls: &[Vec<GoCall>]) {
        for (file_index, file_calls) in calls.iter().enumerate() {
            for call in file_calls {
                let lower = call.callee.to_ascii_lowercase();
                match lower.as_str() {
                    "route" | "group" => {
                        let Some(receiver) = call.receiver.as_ref() else {
                            continue;
                        };
                        let (parent, receiver_unresolved) = match self.resolve_receiver(
                            file_index,
                            receiver,
                            call.open,
                            &call.callee,
                        ) {
                            ReceiverOutcome::Router(binding) => (Some(binding), false),
                            ReceiverOutcome::Unresolved => (None, true),
                            ReceiverOutcome::NotRouter => continue,
                        };
                        let (prefix, prefix_resolved) = if lower == "group" {
                            (String::new(), true)
                        } else {
                            match call.arg(0) {
                                Some((start, end)) => {
                                    let arg =
                                        ConstResolver::new(self.files, self.module_path.as_deref())
                                            .eval_arg(file_index, start, end);
                                    match arg {
                                        StaticArg::Static(value) => {
                                            (normalize_prefix(&value), true)
                                        }
                                        StaticArg::Dynamic => {
                                            if let Some(parent) = &parent {
                                                self.dynamic_prefix_exclusions.push((
                                                    parent.clone(),
                                                    DYNAMIC_PATH.to_owned(),
                                                    REASON_DYNAMIC_URL,
                                                ));
                                            }
                                            (DYNAMIC_PATH.to_owned(), false)
                                        }
                                        StaticArg::Invalid => {
                                            if let Some(parent) = &parent {
                                                self.dynamic_prefix_exclusions.push((
                                                    parent.clone(),
                                                    INVALID_PATH.to_owned(),
                                                    REASON_INVALID_URL,
                                                ));
                                            }
                                            (INVALID_PATH.to_owned(), false)
                                        }
                                        StaticArg::Missing => (String::new(), true),
                                    }
                                }
                                None => (String::new(), true),
                            }
                        };
                        let closure_index = usize::from(lower == "route");
                        let callback = call
                            .arg(closure_index)
                            .and_then(|(start, end)| self.callback_param(file_index, start, end));
                        match (prefix_resolved && !receiver_unresolved, callback) {
                            (true, Some((param_name, param_offset))) => {
                                let child = BindingId::new(file_index, param_offset, param_name);
                                let parent = parent.expect("resolved receiver");
                                let parent_root = self.ensure(&parent);
                                let child_root = self.ensure(&child);
                                self.info
                                    .entry(child_root)
                                    .or_default()
                                    .edges
                                    .push((parent_root, prefix));
                            }
                            (true, None) => {
                                // The callback cannot be resolved: report the
                                // nested router instead of rooting its routes.
                                let known = parent
                                    .as_ref()
                                    .map_or(String::new(), |parent| self.known_prefix(parent));
                                self.unresolved_mount_exclusions.insert(join_prefix(
                                    &join_prefix(&known, &prefix),
                                    UNRESOLVED_MOUNT_SEGMENT,
                                ));
                            }
                            (false, Some((param_name, param_offset))) => {
                                // Dynamic prefix or unresolved receiver: the
                                // closure's routes must not be served at the root.
                                let child = BindingId::new(file_index, param_offset, param_name);
                                let child_root = self.ensure(&child);
                                self.info.entry(child_root).or_default().targeted = true;
                            }
                            (false, None) => {
                                if receiver_unresolved {
                                    self.unresolved_mount_exclusions
                                        .insert(join_prefix(&prefix, UNRESOLVED_MOUNT_SEGMENT));
                                }
                            }
                        }
                    }
                    "mount" => {
                        let Some(receiver) = call.receiver.as_ref() else {
                            continue;
                        };
                        let (parent, receiver_unresolved) = match self.resolve_receiver(
                            file_index,
                            receiver,
                            call.open,
                            &call.callee,
                        ) {
                            ReceiverOutcome::Router(binding) => (Some(binding), false),
                            ReceiverOutcome::Unresolved => (None, true),
                            ReceiverOutcome::NotRouter => continue,
                        };
                        let (prefix, prefix_resolved) =
                            call.arg(0).map_or((String::new(), true), |(start, end)| {
                                let arg =
                                    ConstResolver::new(self.files, self.module_path.as_deref())
                                        .eval_arg(file_index, start, end);
                                match arg {
                                    StaticArg::Static(value) => (normalize_prefix(&value), true),
                                    StaticArg::Dynamic => (DYNAMIC_PATH.to_owned(), false),
                                    StaticArg::Invalid => (INVALID_PATH.to_owned(), false),
                                    StaticArg::Missing => (String::new(), true),
                                }
                            });
                        let target_range = call.arg(1);
                        let target =
                            target_range.map_or(RouterTarget::Unresolved, |(start, end)| {
                                // A selector target (`s.r`) resolves through the
                                // struct field so the mount edge is created
                                // instead of rooting the field's routes.
                                if let Some(binding) =
                                    self.resolve_selector_binding(file_index, start, end)
                                {
                                    return RouterTarget::Node(binding);
                                }
                                self.resolve_router_expr(
                                    file_index,
                                    start,
                                    end,
                                    0,
                                    &mut HashSet::new(),
                                )
                            });
                        // Whatever the expression statically contains must not
                        // also be served at the root: mark every reachable
                        // router binding as a mount target, even when the mount
                        // itself stays unresolved (fail closed).
                        if let Some((start, end)) = target_range {
                            let mut possible = BTreeSet::new();
                            self.collect_bindings(
                                file_index,
                                start,
                                end,
                                0,
                                &mut HashSet::new(),
                                &mut possible,
                            );
                            for binding in possible {
                                let root = self.ensure(&binding);
                                self.info.entry(root).or_default().targeted = true;
                            }
                        }
                        if !prefix_resolved {
                            // A dynamic/invalid mount prefix is never used as a
                            // literal route prefix; report it at the known
                            // parent prefix and keep the target fail-closed.
                            let known = parent
                                .as_ref()
                                .map_or(String::new(), |parent| self.known_prefix(parent));
                            self.unresolved_mount_exclusions
                                .insert(join_prefix(&known, UNRESOLVED_MOUNT_SEGMENT));
                            continue;
                        }
                        if receiver_unresolved {
                            let known = parent
                                .as_ref()
                                .map_or(String::new(), |parent| self.known_prefix(parent));
                            self.unresolved_mount_exclusions.insert(join_prefix(
                                &join_prefix(&known, &prefix),
                                UNRESOLVED_MOUNT_SEGMENT,
                            ));
                            continue;
                        }
                        match target {
                            RouterTarget::Node(node) => {
                                let node_root = self.ensure(&node);
                                if let Some(parent) = &parent {
                                    let parent_root = self.ensure(parent);
                                    self.info
                                        .entry(node_root.clone())
                                        .or_default()
                                        .edges
                                        .push((parent_root, prefix));
                                } else {
                                    self.unresolved_mount_exclusions
                                        .insert(join_prefix(&prefix, UNRESOLVED_MOUNT_SEGMENT));
                                }
                                self.info.entry(node_root).or_default().targeted = true;
                            }
                            RouterTarget::Fresh => {}
                            RouterTarget::Unresolved => {
                                let known = parent
                                    .as_ref()
                                    .map_or(String::new(), |parent| self.known_prefix(parent));
                                let mount_path = join_prefix(&known, &prefix);
                                self.unresolved_mount_exclusions
                                    .insert(join_prefix(&mount_path, UNRESOLVED_MOUNT_SEGMENT));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Router parameter of a `Route`/`Group` callback: an inline
    /// `func(r chi.Router) { ... }` literal or a named callback function.
    fn callback_param(&mut self, file: usize, start: usize, end: usize) -> Option<(String, usize)> {
        if let Some(param) = closure_param(self.files[file].masked(), start, end) {
            return Some(param);
        }
        let func = self.resolve_callback_func(file, start, end)?;
        func.params
            .first()
            .filter(|param| !param.name.is_empty())
            .map(|param| (param.name.clone(), param.offset))
    }

    /// Resolve a callback argument (`apiRoutes`, `api.Routes`, `s.routes`) to
    /// its function declaration.
    fn resolve_callback_func(&mut self, file: usize, start: usize, end: usize) -> Option<FuncDecl> {
        let masked = self.files[file].masked().to_owned();
        let (start, end) = trim_range(&masked, start, end);
        let text = &masked[start..end];
        let (name, name_start) = trailing_ident(text)?;
        let head = text[..name_start].trim().trim_end_matches('.').trim();
        if !head.is_empty()
            && let Some((alias, _)) = trailing_ident(head)
            && self.files[file].imports.contains_key(&alias)
            && let Some(dir) = self.import_dir(file, &alias)
            && let Some(func) = self.find_package_func(&dir, &name)
        {
            return Some(func);
        }
        if let Some(func) = self.files[file]
            .funcs
            .iter()
            .find(|func| func.name.as_deref() == Some(&name))
        {
            return Some(func.clone());
        }
        let dir = parent_dir(&self.files[file].rel);
        self.find_package_func(&dir, &name)
    }

    fn find_package_func(&self, dir: &str, name: &str) -> Option<FuncDecl> {
        self.files
            .iter()
            .filter(|file| parent_dir(&file.rel) == dir)
            .flat_map(|file| file.funcs.iter())
            .find(|func| func.name.as_deref() == Some(name))
            .cloned()
    }
}
