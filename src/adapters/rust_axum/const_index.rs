//! Constant binding index and crate/module path resolution.

use super::*;

// ---------------------------------------------------------------------------
// Constant folding for route path expressions
// ---------------------------------------------------------------------------

/// Bound on identifier chains followed while folding a path expression.
pub(super) const MAX_CONST_DEPTH: usize = 8;

/// One `const`/`static` declaration's initializer and lexical scope.
pub(super) struct ConstBinding {
    pub(super) file_idx: usize,
    pub(super) expr_start: usize,
    pub(super) expr_end: usize,
    /// Byte range of the block the declaration lives in (the whole file for a
    /// module-scope item). A binding only shadows a reference inside it.
    pub(super) scope_start: usize,
    pub(super) scope_end: usize,
}

/// One name imported by a `use` declaration, with the block it is visible in.
///
/// `use` items are items: like `const`, they are in scope for the whole block
/// that contains them, and an inner block's import shadows an outer binding.
pub(super) struct UseBinding {
    pub(super) file_idx: usize,
    /// Offset of the `use` keyword (for cycle bookkeeping and scope checks
    /// when the imported path is itself resolved).
    pub(super) use_offset: usize,
    /// Byte range of the block the declaration lives in.
    pub(super) scope_start: usize,
    pub(super) scope_end: usize,
    /// The imported path's segments (`crate::api::PATH`).
    pub(super) segments: Vec<String>,
}

/// String constants and imported names declared across the scanned tree,
/// keyed by the last path segment.
///
/// Lookup is qualifier-aware ([`ConstIndex::resolve_path`]): an unqualified
/// name resolves lexically within the route's own file (the innermost block
/// containing the reference, then an imported binding from another file), a
/// qualified path (`crate::api::PATH`, `super::auth::PATH`) maps to that
/// module's file, and otherwise several distinct values for one name are
/// ambiguous and fail closed (no route is invented).
#[derive(Default)]
pub(super) struct ConstIndex {
    pub(super) by_name: HashMap<String, Vec<ConstBinding>>,
    uses: HashMap<String, Vec<UseBinding>>,
    /// Inline `mod NAME { ... }` bodies per file, indexed like `files`, so a
    /// `super::` inside an inline module can leave that module first.
    inline_mods: Vec<Vec<InlineMod>>,
}

impl ConstIndex {
    pub(super) fn collect(files: &[FileData]) -> Self {
        let mut index = Self::default();
        for (file_idx, file) in files.iter().enumerate() {
            collect_const_bindings(&file.source, file_idx, &mut index.by_name);
            collect_use_bindings(&file.source, file_idx, &mut index.uses);
            index.inline_mods.push(collect_inline_mods(&file.source));
        }
        index
    }

    /// Resolve a constant path as seen from `file_idx` at `use_offset` to a
    /// unique string value.
    ///
    /// An unqualified name resolves lexically: the innermost same-file
    /// binding whose block contains the reference wins (a `mod` or function
    /// body is a block, so a nested declaration never shadows an outer one
    /// from outside). With no same-file binding in scope, a binding declared
    /// in another file (an imported name) is used. A qualified path
    /// (`crate::api::PATH`, `super::auth::PATH`) resolves the qualifier to the
    /// module's file(s) first, so a same-file shadow cannot win. Without a
    /// resolvable qualifier only a tree-wide unique value resolves. Every
    /// selected candidate must fold: a candidate that fails (cycle,
    /// non-string initializer) makes the whole lookup fail closed rather
    /// than being skipped in favour of another value.
    pub(super) fn resolve_path(
        &self,
        files: &[FileData],
        file_idx: usize,
        use_offset: usize,
        segments: &[String],
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        if depth > MAX_CONST_DEPTH {
            return None;
        }
        let name = segments.last()?;
        let candidates: Vec<&ConstBinding> =
            if segments.len() == 1 {
                let bindings = self.by_name.get(name);
                let in_scope: Vec<&ConstBinding> = bindings
                    .into_iter()
                    .flatten()
                    .filter(|binding| {
                        binding.file_idx == file_idx
                            && binding.scope_start <= use_offset
                            && use_offset < binding.scope_end
                    })
                    .collect();
                let in_scope_uses: Vec<&UseBinding> = self
                    .uses
                    .get(name)
                    .into_iter()
                    .flatten()
                    .filter(|binding| {
                        binding.file_idx == file_idx
                            && binding.scope_start <= use_offset
                            && use_offset < binding.scope_end
                    })
                    .collect();
                let innermost_const = in_scope.iter().map(|binding| binding.scope_start).max();
                let innermost_use = in_scope_uses
                    .iter()
                    .map(|binding| binding.scope_start)
                    .max();
                match (innermost_const, innermost_use) {
                    // An import in a narrower block wins over an outer constant,
                    // exactly as rustc resolves the name.
                    (Some(const_scope), Some(use_scope)) if use_scope > const_scope => {
                        return self.resolve_use(files, &in_scope_uses, use_scope, depth, visiting);
                    }
                    // A constant declared in a narrower block wins over an outer
                    // import, exactly as rustc resolves the name.
                    (Some(const_scope), Some(use_scope)) if const_scope > use_scope => in_scope
                        .into_iter()
                        .filter(|binding| binding.scope_start == const_scope)
                        .collect(),
                    // A `const` and a `use` of one name in the same block is a
                    // Rust name conflict: fail closed.
                    (Some(_), Some(_)) => return None,
                    (Some(_), None) => {
                        // The innermost enclosing block wins; ties (cfg
                        // alternatives) must agree on one value.
                        let innermost = innermost_const.unwrap_or(0);
                        in_scope
                            .into_iter()
                            .filter(|binding| binding.scope_start == innermost)
                            .collect()
                    }
                    (None, Some(use_scope)) => {
                        return self.resolve_use(files, &in_scope_uses, use_scope, depth, visiting);
                    }
                    (None, None) => {
                        let other_file: Vec<&ConstBinding> = bindings
                            .into_iter()
                            .flatten()
                            .filter(|binding| binding.file_idx != file_idx)
                            .collect();
                        if other_file.is_empty() {
                            return None;
                        }
                        other_file
                    }
                }
            } else {
                let qualifier = &segments[..segments.len() - 1];
                let inline_mods = self
                    .inline_mods
                    .get(file_idx)
                    .map_or(&[][..], Vec::as_slice);
                match qualified_module_files(files, file_idx, use_offset, inline_mods, qualifier) {
                    Some(target) => {
                        let filtered: Vec<&ConstBinding> =
                            self.by_name
                                .get(name)
                                .into_iter()
                                .flatten()
                                .filter(|binding| {
                                    target.files.contains(files[binding.file_idx].rel.as_str())
                                })
                                .filter(|binding| match target.inline_scope {
                                    Some((open, close)) => {
                                        binding.scope_start == open && binding.scope_end == close
                                    }
                                    // A binding declared directly in an inline module
                                    // body is a member of that submodule, not of the
                                    // file module: `super::P` from inside `mod a` must
                                    // not see `a`'s `P`.
                                    None => !self.inline_mods.get(binding.file_idx).is_some_and(
                                        |modules| {
                                            modules.iter().any(|module| {
                                                module.open == binding.scope_start
                                                    && module.close == binding.scope_end
                                            })
                                        },
                                    ),
                                })
                                .collect();
                        if filtered.is_empty() {
                            return None;
                        }
                        filtered
                    }
                    None => self.by_name.get(name).into_iter().flatten().collect(),
                }
            };
        let mut value: Option<String> = None;
        for binding in candidates {
            if !visiting.insert((binding.file_idx, binding.expr_start)) {
                // A cycle cannot resolve: fail closed.
                return None;
            }
            let candidate = eval_const_expr(
                files,
                self,
                binding.file_idx,
                binding.expr_start,
                binding.expr_end,
                depth + 1,
                true,
                visiting,
            );
            visiting.remove(&(binding.file_idx, binding.expr_start));
            let candidate = candidate?;
            match &value {
                Some(existing) if *existing != candidate => return None,
                Some(_) => {}
                None => value = Some(candidate),
            }
        }
        value
    }

    /// Resolve the import selected at the innermost `scope` by resolving the
    /// path it renames. Several imports at one scope (cfg alternatives) must
    /// name the same path.
    fn resolve_use(
        &self,
        files: &[FileData],
        in_scope: &[&UseBinding],
        scope: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        let mut chosen: Option<&UseBinding> = None;
        for binding in in_scope
            .iter()
            .filter(|binding| binding.scope_start == scope)
        {
            match chosen {
                Some(existing) if existing.segments != binding.segments => return None,
                Some(_) => {}
                None => chosen = Some(binding),
            }
        }
        let chosen = chosen?;
        if !visiting.insert((chosen.file_idx, chosen.use_offset)) {
            // A cycle cannot resolve: fail closed.
            return None;
        }
        let value = self.resolve_path(
            files,
            chosen.file_idx,
            chosen.use_offset,
            &chosen.segments,
            depth + 1,
            visiting,
        );
        visiting.remove(&(chosen.file_idx, chosen.use_offset));
        value
    }
}

/// Where a Rust path qualifier points: candidate files, and the inline module
/// body when the qualifier names one.
struct ModuleTarget {
    files: HashSet<String>,
    /// `(open, close)` of the named inline module body: only bindings declared
    /// directly in it are members.
    inline_scope: Option<(usize, usize)>,
}

/// One inline `mod NAME { ... }` body in a file.
pub(super) struct InlineMod {
    pub(super) name: String,
    /// Byte range of the module body (between the braces).
    pub(super) open: usize,
    pub(super) close: usize,
    /// Byte range of the block the `mod` item is declared in. Items are in
    /// scope for their whole block, so the name is visible at every offset in
    /// this range, including before the declaration.
    pub(super) scope_start: usize,
    pub(super) scope_end: usize,
}

/// Result of looking up one path segment among inline `mod` declarations.
enum InlineLookup<'a> {
    /// No inline `mod` of that name is in scope.
    Absent,
    /// One inline `mod` is in scope (or several cfg alternatives agree on the
    /// same body).
    Found(&'a InlineMod),
    /// Several cfg alternatives disagree on the body: fail closed.
    Ambiguous,
}

/// Files that may declare a module named by a Rust path qualifier.
///
/// `crate::api::X` resolves to `src/api.rs` or `src/api/mod.rs` (the crate
/// root is the directory of `main.rs`/`lib.rs`); `super::auth::X` resolves
/// relative to the parent module of the route's file. Inline `mod` bodies are
/// walked first: `super` inside `mod a { mod b { ... } }` names `a`, whose
/// items live in the same file, not the file-based parent that a directory
/// mapping alone would pick. A qualifier that names a module itself (`self`,
/// `super`, `crate`) resolves to that module's own file(s), never to every
/// file in the directory. A plain first segment is a name in the current
/// module's scope (Rust 2018 uniform paths): an inline `mod` declared in an
/// enclosing block of the reference shadows a same-named file module (items
/// are in scope for their whole block), so it is entered instead, and a name
/// declared inline is never resolved to a file module. When no module file
/// matches, the caller fails closed instead of guessing from tree-wide name
/// uniqueness.
fn qualified_module_files(
    files: &[FileData],
    file_idx: usize,
    ref_offset: usize,
    inline_mods: &[InlineMod],
    qualifier: &[String],
) -> Option<ModuleTarget> {
    let rel = files.get(file_idx)?.rel.as_str();
    let base_dir = module_dir(rel).to_owned();
    // Directory of the module `rel` defines, before any inline modules:
    // `src/server.rs` defines module `server` in `src/server`, a module root
    // file (`mod.rs`/`lib.rs`/`main.rs`) already sits in its own directory.
    let module_own_dir = if is_module_file(rel) {
        base_dir
    } else {
        let stem = rel
            .rsplit('/')
            .next()
            .unwrap_or(rel)
            .trim_end_matches(".rs");
        if base_dir.is_empty() {
            stem.to_owned()
        } else {
            format!("{base_dir}/{stem}")
        }
    };
    // Inline `mod` bodies enclosing the reference, outermost first.
    let mut chain: Vec<&InlineMod> = inline_mods
        .iter()
        .filter(|module| module.open < ref_offset && ref_offset < module.close)
        .collect();
    chain.sort_by_key(|module| module.open);
    // Directory of the module the reference sits in: inline modules add path
    // components to the directory of their file-based children.
    let mut dir = chain.iter().fold(module_own_dir, |dir, module| {
        format!("{dir}/{}", module.name)
    });
    let mut remaining = qualifier;
    // The inline module the qualifier names, when it ends in one.
    let mut inline_target: Option<&InlineMod> = None;
    // Whether the path starts with a plain name, resolved lexically at the
    // reference. `crate`/`self`/`super` start from a module, so only module
    // members resolve there.
    let mut plain_start = false;
    match remaining.first().map(String::as_str) {
        Some("crate") => {
            dir = crate_root_dir(files);
            remaining = &remaining[1..];
        }
        Some("self") => {
            inline_target = chain.last().copied();
            remaining = &remaining[1..];
        }
        Some("super") => {
            // `super` leaves the innermost module: inline modules first, then
            // the file-based parent directory.
            let mut inline_depth = chain.len();
            while remaining.first().map(String::as_str) == Some("super") {
                dir = parent_dir(&dir);
                inline_depth = inline_depth.saturating_sub(1);
                remaining = &remaining[1..];
            }
            inline_target = (inline_depth > 0).then(|| chain[inline_depth - 1]);
        }
        // A plain first segment is a child of the current module.
        _ => plain_start = true,
    }
    if remaining.is_empty() {
        // The qualifier names a module itself.
        if let Some(module) = inline_target {
            // Inline modules live in the reference's own file; only bindings
            // declared directly in the body are members.
            return Some(ModuleTarget {
                files: HashSet::from([rel.to_owned()]),
                inline_scope: Some((module.open, module.close)),
            });
        }
        if qualifier.first().map(String::as_str) == Some("self") {
            return Some(ModuleTarget {
                files: HashSet::from([rel.to_owned()]),
                inline_scope: None,
            });
        }
        let root = crate_root_dir(files);
        if dir == root || dir.is_empty() {
            return Some(ModuleTarget {
                files: ["lib.rs", "main.rs"]
                    .into_iter()
                    .map(|name| {
                        if root.is_empty() {
                            name.to_owned()
                        } else {
                            format!("{root}/{name}")
                        }
                    })
                    .collect(),
                inline_scope: None,
            });
        }
        return Some(ModuleTarget {
            files: HashSet::from([format!("{dir}.rs"), format!("{dir}/mod.rs")]),
            inline_scope: None,
        });
    }
    // Walk the remaining segments. A segment naming an inline `mod` reachable
    // from the reference is that module, never a same-named file module: an
    // unqualified path resolves through the innermost block-scoped `mod` at
    // the reference (a fn-local `mod a` shadows a file `mod a;`), and inside
    // an inline module only its direct members resolve.
    let mut context: Option<&InlineMod> = inline_target;
    for (pos, segment) in remaining.iter().enumerate() {
        let lookup = match context {
            Some(parent) => inline_member(inline_mods, parent, segment),
            None if pos == 0 && plain_start => inline_in_scope(inline_mods, segment, ref_offset),
            None => InlineLookup::Absent,
        };
        let module = match lookup {
            InlineLookup::Found(module) => module,
            // Contradictory cfg alternatives: fail closed rather than pick a
            // body (and never fall back to a file module of that name).
            InlineLookup::Ambiguous => return None,
            InlineLookup::Absent => {
                let joined = remaining[pos..].join("/");
                let base = if dir.is_empty() {
                    joined
                } else {
                    format!("{dir}/{joined}")
                };
                return Some(ModuleTarget {
                    files: HashSet::from([format!("{base}.rs"), format!("{base}/mod.rs")]),
                    inline_scope: None,
                });
            }
        };
        dir = if dir.is_empty() {
            segment.clone()
        } else {
            format!("{dir}/{segment}")
        };
        if pos + 1 == remaining.len() {
            // Inline modules live in the reference's own file; only bindings
            // declared directly in the body are members.
            return Some(ModuleTarget {
                files: HashSet::from([rel.to_owned()]),
                inline_scope: Some((module.open, module.close)),
            });
        }
        context = Some(module);
    }
    None
}

/// Innermost inline `mod` named `name` declared in a block containing
/// `offset`, if any.
fn inline_in_scope<'a>(
    inline_mods: &'a [InlineMod],
    name: &str,
    offset: usize,
) -> InlineLookup<'a> {
    pick_inline(
        inline_mods
            .iter()
            .filter(|module| {
                module.name == name && module.scope_start <= offset && offset < module.scope_end
            })
            .collect(),
    )
}

/// Inline `mod` named `name` declared directly in `parent`'s body, if any.
fn inline_member<'a>(
    inline_mods: &'a [InlineMod],
    parent: &InlineMod,
    name: &str,
) -> InlineLookup<'a> {
    pick_inline(
        inline_mods
            .iter()
            .filter(|module| {
                module.name == name
                    && module.scope_start == parent.open
                    && module.scope_end == parent.close
            })
            .collect(),
    )
}

/// Keep the innermost candidates; cfg alternatives must agree on one body.
fn pick_inline<'a>(candidates: Vec<&'a InlineMod>) -> InlineLookup<'a> {
    let Some(innermost) = candidates.iter().map(|module| module.scope_start).max() else {
        return InlineLookup::Absent;
    };
    let mut candidates = candidates
        .into_iter()
        .filter(|module| module.scope_start == innermost);
    let Some(first) = candidates.next() else {
        return InlineLookup::Absent;
    };
    if candidates.all(|module| module.open == first.open && module.close == first.close) {
        InlineLookup::Found(first)
    } else {
        InlineLookup::Ambiguous
    }
}

/// Directory of the module a file defines (`src/mcp/http.rs` -> `src/mcp`).
pub(super) fn module_dir(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Whether a file is a module root (`mod.rs`, `lib.rs`, `main.rs`).
fn is_module_file(rel: &str) -> bool {
    matches!(
        rel.rsplit('/').next().unwrap_or(rel),
        "mod.rs" | "lib.rs" | "main.rs"
    )
}

fn parent_dir(dir: &str) -> String {
    dir.rsplit_once('/')
        .map_or(String::new(), |(parent, _)| parent.to_owned())
}

/// Directory of the crate root (`src` for a `src/main.rs` project).
fn crate_root_dir(files: &[FileData]) -> String {
    for file in files {
        if matches!(file.rel.as_str(), "src/main.rs" | "src/lib.rs") {
            return module_dir(&file.rel).to_owned();
        }
    }
    if files.iter().any(|file| file.rel.starts_with("src/")) {
        "src".to_owned()
    } else {
        String::new()
    }
}
