//! Handler type-inference expression, member, and import resolution.

use super::*;

impl HandlerTypeIndex<'_> {
    /// Resolve a member access (`req.body`, `store.cache`, `order.totals`)
    /// against a binding's nominal type. `None` means the member's type could
    /// not be followed and the caller should fail open.
    pub(super) fn member_binding(
        &self,
        file: usize,
        base: &TypeBinding,
        field: &str,
        sink: &mut BTreeSet<String>,
    ) -> Option<TypeBinding> {
        let nominal = base.nominal.as_deref()?;
        let context_file = base.origin_file.unwrap_or(file);
        if let Some(ty) = request_member_type(base, field) {
            let binding = self.binding_from_type(context_file, ty);
            sink.extend(binding.refs.iter().cloned());
            return Some(binding);
        }
        if let Some((class_file, ty)) = self.field_type(context_file, nominal, field) {
            let binding = self.binding_from_type(class_file, &ty);
            sink.extend(binding.refs.iter().cloned());
            return Some(binding);
        }
        // A resolved class fully shadows a same-named schema: member access on
        // the class must not fall through to the unrelated schema's fields.
        if self.resolve_class(context_file, nominal).is_none()
            && let Some(fields) = self.schema_fields.get(nominal)
            && let Some((schema_file, type_name, type_refs)) = fields.get(field)
        {
            let mut refs = BTreeSet::new();
            let mut names: Vec<&str> = Vec::new();
            if let Some(name) = type_name.as_deref() {
                names.push(name);
            }
            for reference in type_refs {
                if !names.contains(&reference.as_str()) {
                    names.push(reference.as_str());
                }
            }
            // The member's type may name user classes (directly, as generic
            // arguments, or inside arrays): follow every name from the
            // schema's declaring file so the member does not claim a known
            // empty result, and fail open on any unresolved name (issue #157).
            let mut known = true;
            for name in names {
                // A class in scope shadows a same-named schema or alias: do not
                // seed the shadowed schema/alias name before following the
                // class.
                if self.resolve_class(*schema_file, name).is_none() {
                    self.expand_alias_ref(name, &mut refs, &mut HashSet::new());
                }
                if !self.follow_class_refs(*schema_file, name, &mut refs) {
                    known = false;
                }
            }
            sink.extend(refs.iter().cloned());
            return Some(TypeBinding {
                refs,
                nominal: type_name.clone(),
                known,
                origin_file: Some(*schema_file),
                ..TypeBinding::default()
            });
        }
        None
    }

    /// Type a destructured property from the initializer's nominal class,
    /// schema, or typed Request. When property typing is unavailable on a
    /// nominal value, fail open rather than binding the whole object.
    pub(super) fn destructured_member_binding(
        &self,
        file: usize,
        base: &TypeBinding,
        key: &str,
        sink: &mut BTreeSet<String>,
    ) -> TypeBinding {
        if let Some(binding) = self.member_binding(file, base, key, sink) {
            return binding;
        }
        if base.nominal.is_some() {
            return TypeBinding::unknown();
        }
        base.clone()
    }

    /// Collect schema names referenced by a type annotation; returns false
    /// when an unresolvable name appears. A class in scope shadows a
    /// same-named schema or alias, so its name is not seeded here.
    pub(super) fn collect_type_refs(
        &self,
        file: usize,
        ty: &str,
        out: &mut BTreeSet<String>,
    ) -> bool {
        let mut names = BTreeSet::new();
        let unresolved = scan_ts_type_arg(ty, self.resolvable, &mut names, true);
        for name in names {
            if self.resolve_class(file, &name).is_some() {
                continue;
            }
            self.expand_alias_ref(&name, out, &mut HashSet::new());
        }
        !unresolved
    }

    pub(super) fn expand_alias_ref(
        &self,
        name: &str,
        out: &mut BTreeSet<String>,
        visiting: &mut HashSet<String>,
    ) {
        if self.known_schemas.contains(name) {
            out.insert(name.to_owned());
        }
        if !visiting.insert(name.to_owned()) {
            return;
        }
        if let Some(alias) = self.aliases.get(name) {
            for reference in &alias.type_refs {
                self.expand_alias_ref(reference, out, visiting);
            }
        }
        visiting.remove(name);
    }

    pub(super) fn resolve_module_import(
        &self,
        file: usize,
        name: &str,
    ) -> Option<(usize, ImportedName)> {
        let binding = self.models[file].imports.get(name)?;
        let target = resolve_module_path(self.by_path, &self.files[file].rel, &binding.specifier)?;
        Some((target, binding.imported.clone()))
    }

    pub(super) fn resolve_function(&self, file: usize, name: &str) -> Option<(usize, TypeSig)> {
        if let Some(sig) = self.file_types[file]
            .functions
            .get(name)
            .and_then(|sigs| sigs.first())
        {
            return Some((file, sig.clone()));
        }
        let (target, imported) = self.resolve_module_import(file, name)?;
        let imported_name = match imported {
            ImportedName::Named(imported) => imported,
            ImportedName::Default => name.to_owned(),
            ImportedName::Namespace => return None,
        };
        self.file_types[target]
            .functions
            .get(&imported_name)
            .and_then(|sigs| sigs.first())
            .map(|sig| (target, sig.clone()))
    }

    pub(super) fn resolve_class(&self, file: usize, name: &str) -> Option<(usize, &ClassTypes)> {
        self.resolve_class_inner(file, name, 0)
    }

    pub(super) fn resolve_class_inner(
        &self,
        file: usize,
        name: &str,
        depth: usize,
    ) -> Option<(usize, &ClassTypes)> {
        if depth > MAX_TYPE_INFER_DEPTH {
            return None;
        }
        resolve_class_decl(
            self.file_types,
            self.files,
            self.models,
            self.by_path,
            file,
            name,
        )
    }

    /// Declared signature of `method`, with the type parameters of the class
    /// that declared it (a return type mentioning one of them cannot be
    /// resolved without substituting the receiver's type arguments).
    pub(super) fn method_sig(
        &self,
        file: usize,
        class: &str,
        method: &str,
        depth: usize,
    ) -> Option<(usize, TypeSig, Vec<String>)> {
        if depth > MAX_TYPE_INFER_DEPTH {
            return None;
        }
        let (class_file, class_types) = self.resolve_class(file, class)?;
        if let Some(sig) = class_types
            .methods
            .get(method)
            .and_then(|sigs| sigs.first())
        {
            return Some((class_file, sig.clone(), class_types.type_params.clone()));
        }
        for base in &class_types.bases {
            let Some(base_name) = base_type_name(base) else {
                continue;
            };
            if let Some(found) = self.method_sig(class_file, &base_name, method, depth + 1) {
                return Some(found);
            }
        }
        None
    }

    pub(super) fn field_type(
        &self,
        file: usize,
        class: &str,
        field: &str,
    ) -> Option<(usize, String)> {
        self.field_type_inner(file, class, field, 0)
    }

    pub(super) fn field_type_inner(
        &self,
        file: usize,
        class: &str,
        field: &str,
        depth: usize,
    ) -> Option<(usize, String)> {
        if depth > MAX_TYPE_INFER_DEPTH {
            return None;
        }
        let (class_file, class_types) = self.resolve_class(file, class)?;
        if let Some(types) = class_types.fields.get(field) {
            return types.first().cloned().map(|ty| (class_file, ty));
        }
        for base in &class_types.bases {
            let Some(base_name) = base_type_name(base) else {
                continue;
            };
            if let Some(ty) = self.field_type_inner(class_file, &base_name, field, depth + 1) {
                return Some(ty);
            }
        }
        None
    }

    pub(super) fn infer_expr(
        &self,
        file: usize,
        text: &str,
        env: &HashMap<String, TypeBinding>,
        sink: &mut BTreeSet<String>,
        depth: usize,
    ) -> TypeBinding {
        if depth > MAX_TYPE_INFER_DEPTH {
            return TypeBinding::unknown();
        }
        let text = strip_outer_parens_ts(text);
        if let Some((inner, asserted)) = split_top_level_as(text) {
            let mut binding = self.infer_expr(file, inner, env, sink, depth + 1);
            if asserted == "const" {
                return binding;
            }
            if matches!(asserted, "any" | "unknown") {
                // Asserting `any`/`unknown` erases the type: fail open.
                return TypeBinding::unknown();
            }
            // The assertion supplies the value's type: follow classes it names
            // (not just collect their bare names) and let its known-ness be
            // authoritative, so an unresolved asserted type fails open even
            // when the inner value was known (issue #157).
            let asserted_binding = self.binding_from_type(file, asserted);
            sink.extend(asserted_binding.refs.iter().cloned());
            binding.refs.extend(asserted_binding.refs);
            if asserted_binding.nominal.is_some() {
                binding.nominal = asserted_binding.nominal;
                binding.type_args = asserted_binding.type_args;
            }
            binding.known = asserted_binding.known;
            return binding;
        }
        if text.is_empty() {
            return TypeBinding::unknown();
        }
        if starts_with_keyword(text, 0, "await") {
            return self.infer_expr(file, &text["await".len()..], env, sink, depth + 1);
        }
        if let Some(inner) = text.strip_suffix('!') {
            return self.infer_expr(file, inner, env, sink, depth + 1);
        }
        let bytes = text.as_bytes();
        if matches!(bytes[0], b'\'' | b'"' | b'`') && skip_local_quoted(text, 0) == Some(text.len())
        {
            return TypeBinding::known_no_schema();
        }
        if matches!(text, "true" | "false" | "null" | "undefined")
            || bytes[0].is_ascii_digit()
            || (bytes[0] == b'-' && bytes.get(1).is_some_and(|b| b.is_ascii_digit()))
        {
            return TypeBinding::known_no_schema();
        }
        if bytes[0] == b'{' && find_matching_masked(text, 0, b'{', b'}') == Some(text.len() - 1) {
            let mut binding = TypeBinding {
                known: true,
                ..TypeBinding::default()
            };
            for entry in split_top_level_ts(&text[1..text.len() - 1], b',') {
                let entry = entry.trim();
                if entry.is_empty() {
                    continue;
                }
                let value = if let Some(rest) = entry.strip_prefix("...") {
                    rest.trim()
                } else if let Some(colon) = top_level_colon(entry) {
                    entry[colon + 1..].trim()
                } else {
                    entry
                };
                let inferred = self.infer_expr(file, value, env, sink, depth + 1);
                binding.merge(&inferred);
            }
            return binding;
        }
        if bytes[0] == b'[' && find_matching_masked(text, 0, b'[', b']') == Some(text.len() - 1) {
            let mut binding = TypeBinding {
                known: true,
                ..TypeBinding::default()
            };
            for entry in split_top_level_ts(&text[1..text.len() - 1], b',') {
                let inferred = self.infer_expr(file, entry, env, sink, depth + 1);
                binding.merge(&inferred);
            }
            return binding;
        }
        if starts_with_keyword(text, 0, "new") {
            let rest_start = skip_ws(text, "new".len());
            let rest = &text[rest_start..];
            let name_end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
                .unwrap_or(rest.len());
            let name = &rest[..name_end];
            let mut after_name = rest_start + name_end;
            let maybe_angle = skip_ws(text, after_name);
            let mut constructor_type_args = None;
            if bytes.get(maybe_angle) == Some(&b'<')
                && let Some(angle_close) = find_matching_angle_ts(text, maybe_angle)
            {
                constructor_type_args = Some(&text[maybe_angle + 1..angle_close]);
                after_name = angle_close + 1;
            }
            let open = skip_ws(text, after_name);
            if bytes.get(open) == Some(&b'(')
                && let Some(close) = find_matching_masked(text, open, b'(', b')')
                && skip_ws(text, close + 1) == text.len()
            {
                // An unresolved constructor must not claim a known result; a
                // class constructor keeps the schemas carried by its type
                // arguments and constructor arguments (issue #157).
                let mut binding = self.binding_from_type(file, name);
                if let Some(type_args) = constructor_type_args {
                    let mut arg_refs = BTreeSet::new();
                    let args_known =
                        self.collect_type_refs_following_classes(file, type_args, &mut arg_refs);
                    binding.refs.extend(arg_refs);
                    binding.known &= args_known;
                }
                let args_text = &text[open + 1..close];
                if !args_text.trim().is_empty() {
                    for arg in split_top_level_ts(args_text, b',') {
                        if arg.trim().is_empty() {
                            continue;
                        }
                        let arg_binding = self.infer_expr(file, arg, env, sink, depth + 1);
                        binding.refs.extend(arg_binding.refs.iter().cloned());
                        binding.known &= arg_binding.known;
                    }
                }
                sink.extend(binding.refs.iter().cloned());
                return binding;
            }
            // `new X().method()`: the constructor call is the receiver of a
            // trailing member access, not the whole expression.
        }
        if let Some((callee, args)) = top_level_call(text) {
            let arg_texts = if args.trim().is_empty() {
                Vec::new()
            } else {
                split_top_level_ts(args, b',')
            };
            let mut arg_bindings = Vec::new();
            for arg in &arg_texts {
                arg_bindings.push(self.infer_expr(file, arg, env, sink, depth + 1));
            }
            if let Some(dot) = callee.rfind('.') {
                // `res?.json(...)` / `res!.json(...)`: the chain operator is
                // not part of the receiver expression.
                let receiver = callee[..dot].trim().trim_end_matches(['?', '!']);
                let method = callee[dot + 1..].trim();
                let receiver_binding = self.infer_expr(file, receiver, env, sink, depth + 1);
                if let Some(class) = receiver_binding.nominal.as_deref() {
                    let context_file = receiver_binding.origin_file.unwrap_or(file);
                    if let Some((decl_file, sig, type_params)) =
                        self.method_sig(context_file, class, method, 0)
                    {
                        // A generic class resolves its method return without
                        // substituting the receiver's type arguments
                        // (`Repository<Item>.find(): Order`): the declared
                        // parameter name says nothing about the result.
                        if sig
                            .ret
                            .as_deref()
                            .is_some_and(|ret| mentions_ident(ret, &type_params))
                        {
                            return TypeBinding::unknown();
                        }
                        return self.binding_from_sig(decl_file, &sig, &arg_bindings, sink);
                    }
                    if matches!(class, "Request" | "Response") {
                        let mut binding = TypeBinding::known_nominal("Response");
                        for arg in &arg_bindings {
                            binding.refs.extend(arg.refs.iter().cloned());
                        }
                        return binding;
                    }
                }
                // The result type of a call is the method's return type, not
                // the receiver's: an unresolved method on an otherwise known
                // receiver is still unresolved (issue #157).
                return TypeBinding::unknown();
            }
            let name = callee.trim();
            if let Some((target, sig)) = self.resolve_function(file, name) {
                return self.binding_from_sig(target, &sig, &arg_bindings, sink);
            }
            if matches!(
                name,
                "Number" | "String" | "Boolean" | "parseInt" | "parseFloat" | "require"
            ) {
                let mut binding = TypeBinding::known_no_schema();
                for arg in arg_bindings {
                    binding.refs.extend(arg.refs);
                }
                return binding;
            }
            let mut binding = TypeBinding::unknown();
            for arg in arg_bindings {
                binding.refs.extend(arg.refs);
            }
            return binding;
        }
        if is_simple_js_ident(text) {
            if let Some(binding) = env.get(text) {
                return binding.clone();
            }
            if matches!(text, "req" | "res" | "next") {
                return TypeBinding::known_nominal(text);
            }
            return TypeBinding::unknown();
        }
        if let Some(dot) = top_level_member_dot(text) {
            let base = text[..dot].trim().trim_end_matches(['?', '!']);
            let field = text[dot + 1..].trim();
            let base_binding = self.infer_expr(file, base, env, sink, depth + 1);
            if let Some(binding) = self.member_binding(file, &base_binding, field, sink) {
                return binding;
            }
            return TypeBinding::unknown();
        }
        TypeBinding::unknown()
    }

    pub(super) fn binding_from_sig(
        &self,
        file: usize,
        sig: &TypeSig,
        arg_bindings: &[TypeBinding],
        sink: &mut BTreeSet<String>,
    ) -> TypeBinding {
        let mut binding = match &sig.ret {
            Some(ret) => self.binding_from_type(file, ret),
            // A function with no declared return type cannot be followed:
            // fail open instead of claiming it returns nothing (issue #157).
            None => TypeBinding::unknown(),
        };
        for ((_, param_type), arg_binding) in sig.params.iter().zip(arg_bindings.iter()) {
            binding.refs.extend(arg_binding.refs.iter().cloned());
            if !param_type.is_empty() && !matches!(param_type.as_str(), "any" | "unknown") {
                let param_binding = self.binding_from_type(file, param_type);
                binding.refs.extend(param_binding.refs);
            }
        }
        sink.extend(binding.refs.iter().cloned());
        binding
    }
}
