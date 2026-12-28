//! Cross-file router resolution graph and factory return analysis.

use super::*;

// ---------------------------------------------------------------------------
// Cross-file router resolution
// ---------------------------------------------------------------------------
//
// A node is one router/app value: `(file, local name)`. Mount edges connect a
// parent node to a child node with a prefix; edges may cross files through
// import/export bindings and through router factories (`export function
// productRouter(deps) { const router = Router(); ...; return router; }`).
// Prefixes propagate from roots (applications and standalone routers) over the
// graph, composing nested mounts (`app.use("/api", v1)` + `v1.use("/users",
// users)` -> `/api/users`).
//
// Fail-closed policy: a router that is exported (directly or through an
// exported factory) and has no resolved mount prefix is never emitted at the
// root. Its local routes become `mounted_router_unresolved` exclusions, and
// the unresolved mount itself is recorded with its known prefix (for example
// `/products/<mounted-router-unresolved>`).

pub(super) const MAX_RESOLVE_DEPTH: usize = 24;
pub(super) const MAX_MOUNT_PREFIXES: usize = 16;
pub(super) const MOUNT_PREFIX_BUDGET: usize = 4096;
/// Module extensions in Node's JavaScript-first resolution order, then the
/// TypeScript ones. A `.js` specifier therefore prefers a real `.js` file over
/// a sibling `.ts`, while TypeScript's `./x.js` -> `x.ts` mapping still works
/// when no `.js` exists.
pub(super) const JS_MODULE_EXTENSIONS: &[&str] =
    &["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct NodeId {
    pub(super) file: usize,
    pub(super) name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct MountEdge {
    pub(super) parent: NodeId,
    pub(super) child: NodeId,
    pub(super) prefix: Prefix,
}

#[derive(Debug, Clone, Default)]
pub(super) struct FactoryOutcome {
    pub(super) nodes: BTreeSet<NodeId>,
    pub(super) unresolved: bool,
}

#[derive(Debug, Clone)]
pub(super) enum ResolveOutcome {
    Nodes(BTreeSet<NodeId>),
    NotRouter,
    Unresolved,
}

pub(super) fn factory_outcome_to_resolve(outcome: FactoryOutcome) -> ResolveOutcome {
    // A factory with any unresolved return is ambiguous even when another
    // return resolved: fail closed rather than emit the resolvable branch at
    // the root and silently discard the other.
    if outcome.unresolved {
        ResolveOutcome::Unresolved
    } else if !outcome.nodes.is_empty() {
        ResolveOutcome::Nodes(outcome.nodes)
    } else {
        ResolveOutcome::NotRouter
    }
}

/// Whether `pos` ends a standalone expression (end of input, statement
/// terminator, or closing delimiter).
pub(super) fn expression_terminator(masked: &str, pos: usize) -> bool {
    matches!(
        masked.as_bytes().get(pos),
        None | Some(b';' | b'\n' | b'\r' | b',' | b')' | b']' | b'}')
    )
}

/// JS keywords that can never be a callee or router identifier.
pub(super) fn is_js_reserved_word(word: &str) -> bool {
    matches!(
        word,
        "function"
            | "async"
            | "class"
            | "if"
            | "else"
            | "for"
            | "while"
            | "switch"
            | "try"
            | "catch"
            | "finally"
            | "return"
            | "new"
            | "typeof"
            | "await"
            | "yield"
            | "delete"
            | "void"
            | "in"
            | "instanceof"
            | "throw"
    )
}

pub(super) fn routerish_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("router")
        || lower.contains("route")
        || lower.contains("api")
        || lower.contains("controller")
}

/// Resolve a class declared in `file` or imported by it from another scanned
/// module. Shared by handler type inference and schema property parsing, which
/// needs to know whether a class shadows a same-named global type alias.
pub(super) fn resolve_class_decl<'a>(
    file_types: &'a [FileTypes],
    files: &[ScannedFile],
    models: &[FileModel],
    by_path: &HashMap<String, usize>,
    file: usize,
    name: &str,
) -> Option<(usize, &'a ClassTypes)> {
    if let Some(class) = file_types[file].classes.get(name) {
        return Some((file, class));
    }
    let binding = models[file].imports.get(name)?;
    let target = resolve_module_path(by_path, &files[file].rel, &binding.specifier)?;
    let imported_name = match &binding.imported {
        ImportedName::Named(imported) => imported.as_str(),
        ImportedName::Default => name,
        ImportedName::Namespace => return None,
    };
    file_types[target]
        .classes
        .get(imported_name)
        .map(|class| (target, class))
}

/// Resolve a relative module specifier against the scanned repo files.
///
/// TypeScript ESM commonly imports `./routes.js` for `routes.ts`, so a
/// specifier with an extension also tries every other JS/TS extension.
pub(super) fn resolve_module_path(
    by_path: &HashMap<String, usize>,
    importer: &str,
    specifier: &str,
) -> Option<usize> {
    if !(specifier.starts_with("./") || specifier.starts_with("../")) {
        return None;
    }
    let dir = importer.rsplit_once('/').map_or("", |(dir, _)| dir);
    let joined = if dir.is_empty() {
        specifier.to_owned()
    } else {
        format!("{dir}/{specifier}")
    };
    let normalized = normalize_module_path(&joined)?;
    let mut candidates = Vec::new();
    candidates.push(normalized.clone());
    match split_module_ext(&normalized) {
        Some((stem, ext)) => {
            for alt in JS_MODULE_EXTENSIONS {
                if *alt != ext {
                    candidates.push(format!("{stem}.{alt}"));
                }
            }
        }
        None => {
            for ext in JS_MODULE_EXTENSIONS {
                candidates.push(format!("{normalized}.{ext}"));
            }
        }
    }
    for ext in JS_MODULE_EXTENSIONS {
        candidates.push(format!("{normalized}/index.{ext}"));
    }
    candidates
        .iter()
        .find_map(|candidate| by_path.get(candidate).copied())
}

pub(super) fn normalize_module_path(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

pub(super) fn split_module_ext(path: &str) -> Option<(&str, &str)> {
    let slash = path.rfind('/').map_or(0, |idx| idx + 1);
    let dot = path[slash..].rfind('.')? + slash;
    Some((&path[..dot], &path[dot + 1..]))
}

pub(super) struct FileModel {
    pub(super) analysis: DeclAnalysis,
    pub(super) handlers: HashMap<String, HandlerDecl>,
    pub(super) scan: CallScan,
    pub(super) imports: HashMap<String, ImportBinding>,
    pub(super) exports: ModuleExports,
}

pub(super) struct Resolver<'a> {
    pub(super) files: &'a [ScannedFile],
    pub(super) models: &'a [FileModel],
    pub(super) by_path: &'a HashMap<String, usize>,
    pub(super) factory_cache: HashMap<(usize, String), FactoryOutcome>,
    pub(super) factory_visiting: HashSet<(usize, String)>,
    pub(super) import_cache: HashMap<(usize, String), ResolveOutcome>,
    pub(super) import_visiting: HashSet<(usize, String)>,
    /// Counts cycle/depth cut-offs. A resolution computed while this counter
    /// advanced is context-dependent and is not memoized: caching it would
    /// poison later resolutions that start outside the cycle.
    pub(super) cycle_hits: usize,
}

impl<'a> Resolver<'a> {
    pub(super) fn new(
        files: &'a [ScannedFile],
        models: &'a [FileModel],
        by_path: &'a HashMap<String, usize>,
    ) -> Self {
        Self {
            files,
            models,
            by_path,
            factory_cache: HashMap::new(),
            factory_visiting: HashSet::new(),
            import_cache: HashMap::new(),
            import_visiting: HashSet::new(),
            cycle_hits: 0,
        }
    }

    pub(super) fn resolve_local(
        &mut self,
        file: usize,
        name: &str,
        depth: usize,
    ) -> ResolveOutcome {
        if depth > MAX_RESOLVE_DEPTH {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        if self.models[file].scan.synthetic_routers.contains(name) {
            return ResolveOutcome::Nodes(BTreeSet::from([NodeId {
                file,
                name: name.to_owned(),
            }]));
        }
        match self.models[file].analysis.decls.get(name).copied() {
            Some(DeclKind::App | DeclKind::Router) => {
                ResolveOutcome::Nodes(BTreeSet::from([NodeId {
                    file,
                    name: name.to_owned(),
                }]))
            }
            Some(DeclKind::Function) => self.factory_returns(file, name, depth),
            Some(DeclKind::Import) => self.resolve_import(file, name, depth),
            Some(DeclKind::Other) => ResolveOutcome::NotRouter,
            None => {
                // `require`/`import` bindings outside express are not recorded
                // as declarations by `collect_decls`, but the import table has
                // them.
                if self.models[file].imports.contains_key(name) {
                    self.resolve_import(file, name, depth)
                } else {
                    ResolveOutcome::NotRouter
                }
            }
        }
    }

    pub(super) fn resolve_import(
        &mut self,
        file: usize,
        name: &str,
        depth: usize,
    ) -> ResolveOutcome {
        if depth > MAX_RESOLVE_DEPTH {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        let key = (file, name.to_owned());
        if let Some(cached) = self.import_cache.get(&key) {
            return cached.clone();
        }
        if !self.import_visiting.insert(key.clone()) {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        let before = self.cycle_hits;
        let outcome = self.resolve_import_inner(file, name, depth);
        self.import_visiting.remove(&key);
        // Only memoize context-free results: a resolution cut by a cycle or
        // depth limit depends on the visiting stack that produced it.
        if self.cycle_hits == before {
            self.import_cache.insert(key, outcome.clone());
        }
        outcome
    }

    pub(super) fn resolve_import_inner(
        &mut self,
        file: usize,
        name: &str,
        depth: usize,
    ) -> ResolveOutcome {
        let Some(binding) = self.models[file].imports.get(name).cloned() else {
            return ResolveOutcome::NotRouter;
        };
        let Some(target) =
            resolve_module_path(self.by_path, &self.files[file].rel, &binding.specifier)
        else {
            return ResolveOutcome::Unresolved;
        };
        match binding.imported {
            ImportedName::Default => self.resolve_export(target, "default", depth + 1),
            ImportedName::Named(imported) => self.resolve_export(target, &imported, depth + 1),
            ImportedName::Namespace => ResolveOutcome::Unresolved,
        }
    }

    pub(super) fn resolve_export(
        &mut self,
        file: usize,
        name: &str,
        depth: usize,
    ) -> ResolveOutcome {
        if depth > MAX_RESOLVE_DEPTH {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        let binding = if name == "default" {
            self.models[file]
                .exports
                .default
                .clone()
                .or_else(|| self.models[file].exports.named.get("default").cloned())
        } else {
            self.models[file].exports.named.get(name).cloned()
        };
        let Some(binding) = binding else {
            return ResolveOutcome::Unresolved;
        };
        match binding {
            ExportBinding::Local(local) => self.resolve_local(file, &local, depth + 1),
            ExportBinding::Object(_) => ResolveOutcome::Unresolved,
            ExportBinding::Inline(start) => self.resolve_inline(file, start, depth + 1),
            ExportBinding::ReExport {
                specifier,
                imported,
            } => {
                let Some(target) =
                    resolve_module_path(self.by_path, &self.files[file].rel, &specifier)
                else {
                    return ResolveOutcome::Unresolved;
                };
                match imported {
                    ImportedName::Default => self.resolve_export(target, "default", depth + 1),
                    ImportedName::Named(name) => self.resolve_export(target, &name, depth + 1),
                    ImportedName::Namespace => ResolveOutcome::Unresolved,
                }
            }
            ExportBinding::Unresolved => ResolveOutcome::Unresolved,
        }
    }

    pub(super) fn resolve_inline(
        &mut self,
        file: usize,
        start: usize,
        depth: usize,
    ) -> ResolveOutcome {
        if depth > MAX_RESOLVE_DEPTH {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        let start = {
            let masked = &self.files[file].lex.masked;
            skip_ws(masked, start)
        };
        enum InlineShape {
            Synthetic(String),
            Ident(String),
            Call(String),
            FunctionBody(usize, usize, bool),
            InlineRouter,
            Other,
        }
        let shape = {
            let masked = &self.files[file].lex.masked;
            let bytes = masked.as_bytes();
            let scan = &self.models[file].scan;
            let return_name = format!("@return:{start}");
            let inline_name = format!("@inline:{start}");
            if scan.synthetic_routers.contains(&return_name) {
                InlineShape::Synthetic(return_name)
            } else if scan.synthetic_routers.contains(&inline_name) {
                InlineShape::Synthetic(inline_name)
            } else if starts_with_keyword(masked, start, "function")
                || starts_with_keyword(masked, start, "async")
                    && starts_with_keyword(
                        masked,
                        skip_ws(masked, start + "async".len()),
                        "function",
                    )
            {
                // Function expressions are tested before the bare-identifier
                // branch: `function` is a keyword, never a callee.
                match parse_named_function_expr(masked, start) {
                    Some((_, body_open, body_end, _)) => {
                        InlineShape::FunctionBody(body_open, body_end, true)
                    }
                    None => InlineShape::Other,
                }
            } else if let Some((_, arrow_end)) = starts_arrow_function(masked, start) {
                let body_open = skip_ws(masked, arrow_end);
                let block = bytes.get(body_open) == Some(&b'{');
                let body_end = find_body_end(masked, arrow_end);
                InlineShape::FunctionBody(body_open, body_end, block)
            } else if let Some((name, end)) = parse_ident_at(masked, start) {
                if is_js_reserved_word(&name) {
                    InlineShape::Other
                } else {
                    let after = skip_ws(masked, end);
                    if bytes.get(after) == Some(&b'(') {
                        InlineShape::Call(name)
                    } else if bytes.get(after) == Some(&b'.') {
                        InlineShape::InlineRouter
                    } else if expression_terminator(masked, after) {
                        InlineShape::Ident(name)
                    } else {
                        // Computed or mixed expression (`flag ? a : b`,
                        // `a || b`, `a && b`): which router is exported is not
                        // static, so fail closed instead of guessing one.
                        InlineShape::Other
                    }
                }
            } else {
                InlineShape::Other
            }
        };
        match shape {
            InlineShape::Synthetic(name) => {
                ResolveOutcome::Nodes(BTreeSet::from([NodeId { file, name }]))
            }
            InlineShape::Ident(name) => self.resolve_local(file, &name, depth + 1),
            InlineShape::Call(callee) => self.resolve_local(file, &callee, depth + 1),
            InlineShape::FunctionBody(body_open, body_end, block) => {
                let outcome = if block {
                    self.factory_block_returns(file, body_open, body_end, depth + 1)
                } else {
                    self.factory_expr_return(file, body_open, body_end, depth + 1)
                };
                factory_outcome_to_resolve(outcome)
            }
            InlineShape::InlineRouter => ResolveOutcome::NotRouter,
            InlineShape::Other => ResolveOutcome::Unresolved,
        }
    }

    pub(super) fn factory_returns(
        &mut self,
        file: usize,
        name: &str,
        depth: usize,
    ) -> ResolveOutcome {
        if depth > MAX_RESOLVE_DEPTH {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        let key = (file, name.to_owned());
        if let Some(cached) = self.factory_cache.get(&key) {
            return factory_outcome_to_resolve(cached.clone());
        }
        if !self.factory_visiting.insert(key.clone()) {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        let before = self.cycle_hits;
        let outcome = match self.models[file].handlers.get(name).cloned() {
            Some(decl) => {
                if decl.block_body {
                    self.factory_block_returns(file, decl.body_open, decl.body_end, depth + 1)
                } else {
                    self.factory_expr_return(file, decl.body_open, decl.body_end, depth + 1)
                }
            }
            None => {
                // A function whose body could not be parsed is only treated as
                // an unresolvable router when its name looks router-ish;
                // ordinary middleware/handlers are not mount targets.
                if routerish_name(name) {
                    FactoryOutcome {
                        nodes: BTreeSet::new(),
                        unresolved: true,
                    }
                } else {
                    FactoryOutcome::default()
                }
            }
        };
        self.factory_visiting.remove(&key);
        // Only memoize context-free results (see `cycle_hits`).
        if self.cycle_hits == before {
            self.factory_cache.insert(key, outcome.clone());
        }
        factory_outcome_to_resolve(outcome)
    }

    pub(super) fn factory_block_returns(
        &mut self,
        file: usize,
        open: usize,
        end: usize,
        depth: usize,
    ) -> FactoryOutcome {
        let mut outcome = FactoryOutcome::default();
        let returns = {
            let masked = &self.files[file].lex.masked;
            let bytes = masked.as_bytes();
            let mut returns = Vec::new();
            let mut stack: Vec<bool> = vec![false];
            let mut pending_fn = false;
            let mut i = open.saturating_add(1);
            while i < end && i < bytes.len() {
                if is_js_ident_start(bytes[i]) {
                    let start = i;
                    i += 1;
                    while i < end && is_js_ident_byte(bytes[i]) {
                        i += 1;
                    }
                    let word = &masked[start..i];
                    if matches!(word, "function" | "class") {
                        // Skip a nested function/class body entirely: its
                        // returns belong to that declaration, not the factory.
                        if let Some(body_open) = find_body_open(masked, i)
                            && let Some(body_close) =
                                find_matching_masked(masked, body_open, b'{', b'}')
                        {
                            i = body_close + 1;
                        }
                        continue;
                    }
                    if word == "return" && !stack.iter().any(|is_fn| *is_fn) {
                        let (expr_start, expr_end, next) = return_expr_range(masked, i, end);
                        returns.push((expr_start, expr_end));
                        i = next;
                    }
                    continue;
                }
                match bytes[i] {
                    b'=' if bytes.get(i + 1) == Some(&b'>') => {
                        pending_fn = true;
                        i += 2;
                    }
                    b';' => {
                        // A concise arrow body without a brace ends here.
                        pending_fn = false;
                        i += 1;
                    }
                    b'{' => {
                        stack.push(pending_fn);
                        pending_fn = false;
                        i += 1;
                    }
                    b'}' => {
                        stack.pop();
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            returns
        };
        for (start, end) in returns {
            self.resolve_return_expr(file, start, end, depth, &mut outcome);
        }
        outcome
    }

    pub(super) fn factory_expr_return(
        &mut self,
        file: usize,
        start: usize,
        end: usize,
        depth: usize,
    ) -> FactoryOutcome {
        let mut outcome = FactoryOutcome::default();
        self.resolve_return_expr(file, start, end, depth, &mut outcome);
        outcome
    }

    pub(super) fn resolve_return_expr(
        &mut self,
        file: usize,
        start: usize,
        end: usize,
        depth: usize,
        outcome: &mut FactoryOutcome,
    ) {
        let (start, end) = {
            let masked = &self.files[file].lex.masked;
            trim_range(masked, start, end)
        };
        if start >= end {
            return;
        }
        enum ReturnShape {
            Synthetic(String),
            Ident(String),
            Call(String),
            Text(String),
        }
        let shape = {
            let masked = &self.files[file].lex.masked;
            let bytes = masked.as_bytes();
            let scan = &self.models[file].scan;
            let return_name = format!("@return:{start}");
            let inline_name = format!("@inline:{start}");
            if scan.synthetic_routers.contains(&return_name) {
                ReturnShape::Synthetic(return_name)
            } else if scan.synthetic_routers.contains(&inline_name) {
                ReturnShape::Synthetic(inline_name)
            } else if let Some((name, ident_end)) = parse_ident_at(masked, start) {
                let after = skip_ws(masked, ident_end);
                if after >= end || matches!(bytes.get(after), Some(b';' | b'\n' | b'\r' | b',')) {
                    ReturnShape::Ident(name)
                } else if bytes.get(after) == Some(&b'(') {
                    ReturnShape::Call(name)
                } else {
                    ReturnShape::Text(trim_whitespace_slice(masked, start, end).to_owned())
                }
            } else {
                ReturnShape::Text(trim_whitespace_slice(masked, start, end).to_owned())
            }
        };
        match shape {
            ReturnShape::Synthetic(name) => {
                outcome.nodes.insert(NodeId { file, name });
            }
            ReturnShape::Ident(name) => match self.resolve_local(file, &name, depth + 1) {
                ResolveOutcome::Nodes(nodes) => outcome.nodes.extend(nodes),
                ResolveOutcome::Unresolved => outcome.unresolved = true,
                ResolveOutcome::NotRouter => {}
            },
            ReturnShape::Call(callee) => match self.resolve_local(file, &callee, depth + 1) {
                ResolveOutcome::Nodes(nodes) => outcome.nodes.extend(nodes),
                ResolveOutcome::Unresolved => outcome.unresolved = true,
                ResolveOutcome::NotRouter => {
                    if routerish_name(&callee) {
                        outcome.unresolved = true;
                    }
                }
            },
            ReturnShape::Text(text) => {
                let lower = text.to_ascii_lowercase();
                // Inline-created routers/apps are represented by the synthetic
                // node `@return:<start>`; chained route calls were attributed
                // to the same node by `scan_calls`.
                let inline_router = text.starts_with("express") || text.starts_with("Router");
                if inline_router {
                    outcome.nodes.insert(NodeId {
                        file,
                        name: format!("@return:{start}"),
                    });
                    return;
                }
                // A return we cannot reduce to one static value (router-named
                // text, a conditional, or a logical combination) is ambiguous.
                let ambiguous = lower.contains("router")
                    || lower.contains("routes")
                    || text.contains('?')
                    || text.contains("||")
                    || text.contains("&&");
                if ambiguous {
                    outcome.unresolved = true;
                }
            }
        }
    }
}
