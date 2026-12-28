//! Handler type-inference model, index construction, and class reference traversal.

use super::*;

// ---------------------------------------------------------------------------
// Handler type inference (issue #157)
//
// The handler seed pass resolves named types through the project's own
// declarations instead of only reading `Request<...>`/`Response<...>`
// generics: parameter and local annotations, `as` assertions, and the
// declared return types of functions and class methods called from the
// handler. Resolution is static and bounded; anything it cannot follow fails
// open as `schema_seed_unknown`.
// ---------------------------------------------------------------------------

pub(super) const MAX_TYPE_INFER_DEPTH: usize = 8;

/// Declared parameter/return types of one function, method, or arrow.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct TypeSig {
    pub(super) params: Vec<(String, String)>,
    pub(super) ret: Option<String>,
}

/// Methods and fields declared by one class, plus its base classes.
#[derive(Debug, Clone, Default)]
pub(super) struct ClassTypes {
    pub(super) bases: Vec<String>,
    /// Declared type parameters (`class Repository<Order>` -> `["Order"]`).
    pub(super) type_params: Vec<String>,
    pub(super) methods: HashMap<String, Vec<TypeSig>>,
    pub(super) fields: HashMap<String, Vec<String>>,
}

/// Typed parameter pairs `(name, type text)`.
pub(super) type TypedParams = Vec<(String, String)>;

/// `(body start, body end, params)` of a function or block-arrow scope.
pub(super) type TypeScope = (usize, usize, TypedParams);

/// `(declaring file, type_name, type_refs)` of one schema property.
pub(super) type SchemaFieldShape = (usize, Option<String>, Vec<String>);

/// Property shapes of every discovered schema, keyed by schema then property.
pub(super) type SchemaFields = HashMap<String, HashMap<String, SchemaFieldShape>>;

/// Type declarations of one scanned file.
#[derive(Debug, Clone, Default)]
pub(super) struct FileTypes {
    pub(super) functions: HashMap<String, Vec<TypeSig>>,
    pub(super) classes: HashMap<String, ClassTypes>,
    /// Every function or block arrow body scope.
    pub(super) scopes: Vec<TypeScope>,
}

/// A value's statically inferred shape: the schema names it can carry, the
/// nominal type used to resolve member calls, and whether it was understood.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct TypeBinding {
    pub(super) refs: BTreeSet<String>,
    pub(super) nominal: Option<String>,
    pub(super) known: bool,
    /// Generic arguments of a nominal annotation, e.g.
    /// `Request<Params, ResBody, ReqBody, Query>` keeps all four parts.
    pub(super) type_args: Vec<String>,
    /// File whose module scope resolves `nominal` and `type_args`. Member
    /// types carried across files keep the declaring file rather than the
    /// handler file so their imports resolve where they were written.
    pub(super) origin_file: Option<usize>,
}

impl TypeBinding {
    pub(super) fn known_no_schema() -> Self {
        Self {
            known: true,
            ..Self::default()
        }
    }

    pub(super) fn known_nominal(name: &str) -> Self {
        Self {
            nominal: Some(name.to_owned()),
            known: true,
            ..Self::default()
        }
    }

    pub(super) fn unknown() -> Self {
        Self::default()
    }

    pub(super) fn merge(&mut self, other: &TypeBinding) {
        self.refs.extend(other.refs.iter().cloned());
        if self.nominal.is_none() {
            self.nominal = other.nominal.clone();
            if other.nominal.is_some() {
                self.origin_file = other.origin_file;
            }
        }
        if self.type_args.is_empty() {
            self.type_args = other.type_args.clone();
            if self.origin_file.is_none() {
                self.origin_file = other.origin_file;
            }
        }
        self.known &= other.known;
    }
}

/// One `const`/`let`/`var` declaration inside a handler body, with the block
/// scope it belongs to and its position in the handler text.
pub(super) struct LocalDecl {
    pub(super) name: String,
    pub(super) annotation: Option<String>,
    pub(super) init: String,
    pub(super) pos: usize,
    pub(super) scope: (usize, usize),
    /// Property key bound by an unannotated object destructuring
    /// (`const { cache } = store`), so its type can be looked up on the
    /// initializer's nominal class/schema instead of binding the whole object.
    pub(super) property: Option<String>,
}

/// A local binding active only inside its enclosing block scope.
pub(super) struct ScopedBinding {
    pub(super) name: String,
    pub(super) scope: (usize, usize),
    pub(super) pos: usize,
    pub(super) binding: TypeBinding,
}

/// Environment visible at `pos`: base bindings overlaid with local
/// declarations already made in an enclosing block.
pub(super) fn scoped_env(
    base: &HashMap<String, TypeBinding>,
    bindings: &[ScopedBinding],
    pos: usize,
) -> HashMap<String, TypeBinding> {
    let mut env = base.clone();
    for binding in bindings {
        if binding.pos < pos && binding.scope.0 <= pos && pos < binding.scope.1 {
            env.insert(binding.name.clone(), binding.binding.clone());
        }
    }
    env
}

/// Memoized state for one class-reference traversal.
///
/// `done` caches completed subtrees keyed by `(declaring file, class, depth)`.
/// A subtree whose result depended on an active cycle ancestor (or on this
/// class being blocked by a descendant back-edge) is not cached, so a later
/// path that does not share that ancestor recomputes it correctly. Direct
/// self-edges are safe to cache, keeping dense DAGs with self-fields linear.
#[derive(Default)]
pub(super) struct ClassRefTraversal {
    pub(super) active: Vec<(usize, String)>,
    pub(super) done: HashMap<(usize, String, usize), (BTreeSet<String>, bool)>,
}

/// Lowest active-stack position reached by a cycle edge in a subtree, and
/// whether every cycle edge at that position was a direct self-edge of the
/// class sitting there (rather than a back-edge from a descendant).
#[derive(Clone, Copy)]
pub(super) struct CycleHit {
    pub(super) min_pos: usize,
    pub(super) min_direct_self: bool,
}

impl CycleHit {
    pub(super) fn merge_opt(current: Option<CycleHit>, next: Option<CycleHit>) -> Option<CycleHit> {
        match (current, next) {
            (None, other) | (other, None) => other,
            (Some(left), Some(right)) => Some(left.merge(right)),
        }
    }

    pub(super) fn merge(self, other: CycleHit) -> CycleHit {
        if other.min_pos < self.min_pos {
            other
        } else if other.min_pos > self.min_pos {
            self
        } else {
            CycleHit {
                min_pos: self.min_pos,
                min_direct_self: self.min_direct_self && other.min_direct_self,
            }
        }
    }
}

/// Project-wide type information used to seed Express handler schemas.
pub(super) struct HandlerTypeIndex<'a> {
    pub(super) files: &'a [ScannedFile],
    pub(super) file_types: &'a [FileTypes],
    pub(super) models: &'a [FileModel],
    pub(super) by_path: &'a HashMap<String, usize>,
    pub(super) known_schemas: &'a HashSet<String>,
    pub(super) aliases: &'a TsAliases,
    /// Names the scanner can resolve to a declaration (schemas, aliases,
    /// classes, functions); anything else in a type position is unresolved.
    pub(super) resolvable: &'a HashSet<String>,
    /// Every class name declared anywhere in the project.
    pub(super) known_classes: &'a HashSet<String>,
    /// Property shapes of discovered interface/object schemas.
    pub(super) schema_fields: &'a SchemaFields,
}

impl HandlerTypeIndex<'_> {
    /// Analyze one handler source slice and return its seed set with whether
    /// the analysis was complete.
    pub(super) fn infer_handler(
        &self,
        file: usize,
        start: usize,
        end: usize,
    ) -> (BTreeSet<String>, bool) {
        let text = &self.files[file].lex.no_comments;
        let end = end.min(text.len());
        if start >= end {
            return (BTreeSet::new(), false);
        }
        let handler = &text[start..end];
        let masked_handler = &self.files[file].lex.masked[start..end];
        // Only a function or arrow expression itself can be analyzed. A
        // handler that merely names one (`controller.list`,
        // `asyncHandler(controller.list)`) or wraps a body inside call
        // arguments (`decorate(controller, () => 1)`) does not show the real
        // handler body: fail open instead of claiming an empty known result
        // (issue #157).
        let Some((handler, masked_handler)) = handler_function_view(handler, masked_handler) else {
            return (BTreeSet::new(), false);
        };
        let params = parse_leading_params(handler).unwrap_or_default();
        // A typed `Request<...>`/`Response<...>` generic keeps the handler
        // known (the legacy pass seeds its type arguments), including handlers
        // whose only write is a redirect/sendFile/write with no JSON body.
        let has_typed_generic = params.iter().any(|(_, ty)| {
            matches!(
                nominal_type_name(ty).as_deref(),
                Some("Request" | "Response")
            ) && !nominal_type_args(ty).is_empty()
        });
        let mut base_env: HashMap<String, TypeBinding> = HashMap::new();
        let mut unknown = false;
        for (name, ty) in params {
            let binding = self.binding_from_type(file, &ty);
            // A `Request`/`Response` annotation is structural: it says
            // nothing about the response value, so a bare name is not itself
            // a reason to give up. An unresolved argument type still is.
            if !binding.known {
                unknown = true;
            }
            base_env.insert(name, binding);
        }
        if let Some(params) = self.enclosing_scope(file, start, end) {
            for (name, ty) in params {
                let binding = self.binding_from_type(file, ty);
                if !binding.known {
                    unknown = true;
                }
                base_env.entry(name.clone()).or_insert(binding);
            }
        }
        // Keep a typed Request/Response parameter binding (it carries the
        // generic arguments for `req.body`/`req.query`/`req.params` and the
        // Response nominal); only fill in defaults for untyped/any params.
        let req_binding = base_env
            .get("req")
            .filter(|binding| binding.nominal.as_deref() == Some("Request"))
            .cloned()
            .unwrap_or_else(|| TypeBinding::known_nominal("Request"));
        base_env.insert("req".to_owned(), req_binding);
        let res_binding = base_env
            .get("res")
            .filter(|binding| binding.nominal.as_deref() == Some("Response"))
            .cloned()
            .unwrap_or_else(|| TypeBinding::known_nominal("Response"));
        base_env.insert("res".to_owned(), res_binding);
        base_env.insert("next".to_owned(), TypeBinding::known_no_schema());

        let mut sink = BTreeSet::new();
        let mut bindings: Vec<ScopedBinding> = Vec::new();
        for decl in local_decls(handler, masked_handler) {
            let env = scoped_env(&base_env, &bindings, decl.pos);
            let binding = if let Some(annotation) = &decl.annotation {
                let binding = self.binding_from_type(file, annotation);
                if !binding.known {
                    unknown = true;
                }
                sink.extend(binding.refs.iter().cloned());
                binding
            } else if let Some(key) = decl.property.as_deref() {
                // Type the bound property from the initializer's nominal
                // class/schema; do not seed every field of the whole object.
                let mut init_sink = BTreeSet::new();
                let inferred = self.infer_expr(file, &decl.init, &env, &mut init_sink, 0);
                let binding = self.destructured_member_binding(file, &inferred, key, &mut sink);
                if !binding.known {
                    unknown = true;
                }
                sink.extend(binding.refs.iter().cloned());
                binding
            } else {
                let binding = self.infer_expr(file, &decl.init, &env, &mut sink, 0);
                sink.extend(binding.refs.iter().cloned());
                binding
            };
            bindings.push(ScopedBinding {
                name: decl.name,
                scope: decl.scope,
                pos: decl.pos,
                binding,
            });
        }
        let mut saw_response_write = false;
        for (receiver, arg, type_args, call_pos, method) in response_calls(handler) {
            let env = scoped_env(&base_env, &bindings, call_pos);
            // Only a call on the response object is a response write: a
            // `.send(...)` on some other receiver (a mailer, a queue) must not
            // seed the route (issue #157).
            let mut receiver_sink = BTreeSet::new();
            let receiver_binding = self.infer_expr(file, receiver, &env, &mut receiver_sink, 0);
            if !is_response_receiver(&receiver_binding, receiver) {
                continue;
            }
            // `redirect`/`sendFile`/`write` are recognized writes for a typed
            // Request/Response handler (preserving the legacy-known generic
            // contract); an untyped handler with only those still fails open.
            let is_aux_write = matches!(method, "redirect" | "sendFile" | "write");
            if is_aux_write && !has_typed_generic {
                continue;
            }
            saw_response_write = true;
            if let Some(type_args) = type_args {
                let binding = self.binding_from_type(file, type_args);
                sink.extend(binding.refs.iter().cloned());
                if !binding.known {
                    unknown = true;
                }
            }
            if !arg.is_empty() {
                let binding = self.infer_expr(file, arg, &env, &mut sink, 0);
                sink.extend(binding.refs.iter().cloned());
                // A redirect target / sendFile path / write chunk is not a
                // schema-bearing JSON body: a typed handler stays known.
                if !binding.known && !is_aux_write {
                    unknown = true;
                }
            }
        }
        // An inline body with no recognized response write (delegating to a
        // helper, `res.write`, `res.render`, ...) does not show what the route
        // returns: fail open instead of claiming an empty known result.
        if !saw_response_write {
            unknown = true;
        }
        (sink, !unknown)
    }

    pub(super) fn enclosing_scope(
        &self,
        file: usize,
        start: usize,
        end: usize,
    ) -> Option<&Vec<(String, String)>> {
        self.file_types[file]
            .scopes
            .iter()
            .filter(|(scope_start, scope_end, _)| *scope_start <= start && end <= *scope_end)
            .min_by_key(|(scope_start, scope_end, _)| scope_end - scope_start)
            .map(|(_, _, params)| params)
    }

    /// Parse a type annotation into a binding, collecting schema names.
    pub(super) fn binding_from_type(&self, file: usize, ty: &str) -> TypeBinding {
        let mut refs = BTreeSet::new();
        let known = self.collect_type_refs_following_classes(file, ty, &mut refs);
        let nominal = nominal_type_name(ty);
        let type_args = nominal_type_args(ty);
        TypeBinding {
            refs,
            nominal,
            known,
            type_args,
            origin_file: Some(file),
        }
    }

    /// Follow one user class name into the schema refs its declared fields and
    /// constructor parameters carry. A class in scope shadows a same-named
    /// schema or alias; known schema/alias names are a no-op returning true;
    /// false means the name could not be resolved or the class could not be
    /// followed completely (unresolved type or bound).
    pub(super) fn follow_class_refs(
        &self,
        file: usize,
        name: &str,
        refs: &mut BTreeSet<String>,
    ) -> bool {
        if self.resolve_class(file, name).is_none() {
            return self.known_schemas.contains(name) || self.aliases.contains_key(name);
        }
        let mut traversal = ClassRefTraversal::default();
        let (child_refs, known, _) = self.collect_class_refs(file, name, &mut traversal, 0);
        refs.extend(child_refs);
        known
    }

    /// Collect schema refs from a type annotation and follow any user classes
    /// it names (its nominal type, generic arguments, and base applications)
    /// into the schemas those classes carry, instead of claiming a known empty
    /// result (issue #157).
    pub(super) fn collect_type_refs_following_classes(
        &self,
        file: usize,
        ty: &str,
        out: &mut BTreeSet<String>,
    ) -> bool {
        let mut traversal = ClassRefTraversal::default();
        self.collect_type_refs_following_classes_inner(file, ty, out, &mut traversal, 0)
            .0
    }

    /// Returns `(known, cycle)`: `cycle` reports the lowest active-stack
    /// position reached by a cycle edge in this subtree, used to decide
    /// whether a class result may be memoized.
    pub(super) fn collect_type_refs_following_classes_inner(
        &self,
        file: usize,
        ty: &str,
        out: &mut BTreeSet<String>,
        traversal: &mut ClassRefTraversal,
        depth: usize,
    ) -> (bool, Option<CycleHit>) {
        let mut known = self.collect_type_refs(file, ty, out);
        let mut cycle: Option<CycleHit> = None;
        for ident in type_identifier_names(ty) {
            if is_ts_builtin_type(&ident) {
                continue;
            }
            if self.resolve_class(file, &ident).is_some() {
                // A class in scope shadows a same-named schema or alias.
                let (child_refs, child_known, child_cycle) =
                    self.collect_class_refs(file, &ident, traversal, depth + 1);
                out.extend(child_refs);
                known &= child_known;
                cycle = CycleHit::merge_opt(cycle, child_cycle);
            } else if self.known_schemas.contains(&ident) || self.aliases.contains_key(&ident) {
                continue;
            } else if self.known_classes.contains(&ident) {
                // A class declared elsewhere but not imported in this file is
                // not followable here: fail open instead of claiming known.
                known = false;
            }
        }
        (known, cycle)
    }

    /// Collect schema refs reachable through a user class's declared fields
    /// (constructor parameter properties are recorded as fields) and bases.
    /// Returns `(refs, known, cycle)`; `known` is false when a referenced
    /// type could not be resolved or the recursion bound was reached, and
    /// `cycle` reports cycle edges back to the active stack so results that
    /// depend on an external ancestor are not memoized.
    pub(super) fn collect_class_refs(
        &self,
        file: usize,
        class: &str,
        traversal: &mut ClassRefTraversal,
        depth: usize,
    ) -> (BTreeSet<String>, bool, Option<CycleHit>) {
        let Some((class_file, class_types)) = self.resolve_class(file, class) else {
            return (BTreeSet::new(), false, None);
        };
        let key = (class_file, class.to_owned());
        if let Some(pos) = traversal.active.iter().position(|active| active == &key) {
            let direct_self = traversal.active.last() == Some(&key);
            return (
                BTreeSet::new(),
                true,
                Some(CycleHit {
                    min_pos: pos,
                    min_direct_self: direct_self,
                }),
            );
        }
        if depth > MAX_TYPE_INFER_DEPTH {
            return (BTreeSet::new(), false, None);
        }
        let memo_key = (class_file, class.to_owned(), depth);
        if let Some((refs, known)) = traversal.done.get(&memo_key) {
            return (refs.clone(), *known, None);
        }
        let entry_depth = traversal.active.len();
        traversal.active.push(key);
        let mut out = BTreeSet::new();
        let mut known = true;
        let mut cycle: Option<CycleHit> = None;
        let type_params = class_types.type_params.clone();
        let field_types: Vec<String> = class_types.fields.values().flatten().cloned().collect();
        let bases = class_types.bases.clone();
        for ty in field_types {
            let mentions_param = type_params
                .iter()
                .any(|param| mentions_ident(&ty, std::slice::from_ref(param)));
            let mut field_refs = BTreeSet::new();
            let field_known = self.collect_type_refs(class_file, &ty, &mut field_refs);
            out.extend(field_refs);
            if !mentions_param && !field_known {
                known = false;
            }
            for ident in type_identifier_names(&ty) {
                if type_params.iter().any(|param| param == &ident) || is_ts_builtin_type(&ident) {
                    continue;
                }
                if self.resolve_class(class_file, &ident).is_some() {
                    // A class in scope shadows a same-named schema or alias.
                    let (child_refs, child_known, child_cycle) =
                        self.collect_class_refs(class_file, &ident, traversal, depth + 1);
                    out.extend(child_refs);
                    known &= child_known;
                    cycle = CycleHit::merge_opt(cycle, child_cycle);
                } else if self.known_schemas.contains(&ident) || self.aliases.contains_key(&ident) {
                    continue;
                } else if self.known_classes.contains(&ident) {
                    known = false;
                }
            }
        }
        for base in bases {
            let (base_known, base_cycle) = self.collect_type_refs_following_classes_inner(
                class_file, &base, &mut out, traversal, depth,
            );
            known &= base_known;
            cycle = CycleHit::merge_opt(cycle, base_cycle);
        }
        traversal.active.pop();
        // A result is context-independent unless a cycle edge targets an
        // external ancestor (or a descendant returns to this class, meaning
        // this class is in a nontrivial SCC). A direct self-edge does not make
        // the result depend on the caller, so self-recursive classes memoize.
        let memoize = match cycle {
            None => true,
            Some(hit) => {
                hit.min_pos > entry_depth || (hit.min_pos == entry_depth && hit.min_direct_self)
            }
        };
        if memoize {
            traversal.done.insert(memo_key, (out.clone(), known));
        }
        (out, known, cycle)
    }
}
