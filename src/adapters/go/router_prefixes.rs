//! Router type validation, receiver resolution, prefix composition, and mount reachability.

use super::*;

impl<'a> RouterGraph<'a> {
    /// Whether a receiver binding really is a router: it was created as one,
    /// is mounted somewhere, has a resolved prefix edge, or its declared type
    /// names chi/http router types. `cache.Get(...)` and
    /// `r.URL.Query().Get(...)` fail this check and are not registrations.
    fn binding_is_router(&mut self, binding: &BindingId) -> bool {
        let root = self.find(binding);
        if let Some(info) = self.info.get(&root)
            && (info.is_root || info.targeted || !info.edges.is_empty())
        {
            return true;
        }
        self.binding_type_mentions_router(binding)
    }

    fn binding_type_mentions_router(&self, binding: &BindingId) -> bool {
        let file = &self.files[binding.file];
        for func in &file.funcs {
            for param in func.params.iter().chain(func.receiver_param.iter()) {
                if param.offset == binding.offset
                    && self.type_mentions_router(binding.file, &param.type_text, 0)
                {
                    return true;
                }
            }
        }
        // A struct-field binding (`s.mux`): the declared field type decides.
        for struct_decl in &file.structs {
            for field in &struct_decl.fields {
                if field
                    .names
                    .iter()
                    .any(|(name, offset)| *offset == binding.offset && name == &binding.name)
                    && self.type_mentions_router(binding.file, &field.type_text, 0)
                {
                    return true;
                }
            }
        }
        // Only the binding's own declaration statement counts: a router
        // variable on a nearby line must not leak router-ness onto an
        // unrelated binding. Multi-line declarations continue while a
        // delimiter is still open.
        let start = file.line_of(binding.offset);
        let lines = &file.lines.lines;
        let mut depth = 0i64;
        let mut end = start;
        while end < lines.len() {
            let line = &lines[end];
            if mentions_router_type(line) {
                return true;
            }
            for byte in line.bytes() {
                match byte {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => depth -= 1,
                    _ => {}
                }
            }
            if depth <= 0 {
                break;
            }
            end += 1;
        }
        false
    }

    /// Files of the same package (same directory and package clause), the
    /// binding's own file first.
    fn package_file_indices(&self, file: usize) -> Vec<usize> {
        let dir = parent_dir(&self.files[file].rel);
        let package = self.files[file].package.clone();
        let mut indices: Vec<usize> = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, other)| parent_dir(&other.rel) == dir && other.package == package)
            .map(|(index, _)| index)
            .collect();
        if let Some(position) = indices.iter().position(|index| *index == file) {
            indices.swap(0, position);
        }
        indices
    }

    fn find_struct_in_package(&self, file: usize, name: &str) -> Option<&StructDecl> {
        for index in self.package_file_indices(file) {
            if let Some(decl) = self.files[index]
                .structs
                .iter()
                .find(|decl| decl.name == name)
            {
                return Some(decl);
            }
        }
        None
    }

    fn find_type_alias(&self, file: usize, name: &str) -> Option<(usize, &str)> {
        for index in self.package_file_indices(file) {
            if let Some(alias) = self.files[index].type_aliases.get(name) {
                return Some((index, alias.as_str()));
            }
        }
        None
    }

    /// Follow `type X = Y` / `type X Y` aliases to a same-package struct name.
    fn resolve_struct_name(&self, file: usize, name: &str, depth: usize) -> Option<String> {
        if depth > MAX_ROUTER_DEPTH {
            return None;
        }
        if self.find_struct_in_package(file, name).is_some() {
            return Some(name.to_owned());
        }
        let (alias_file, alias) = self.find_type_alias(file, name)?;
        if alias.contains('.') {
            return None;
        }
        let next = leading_type_name(alias)?;
        if next == name {
            return None;
        }
        self.resolve_struct_name(alias_file, &next, depth + 1)
    }

    /// Field of `type_name` (or a promoted field of one of its embedded
    /// structs), with the binding identity of the field declaration.
    fn struct_field_type(
        &self,
        file: usize,
        type_name: &str,
        field: &str,
        depth: usize,
        visiting: &mut HashSet<(usize, String)>,
    ) -> Option<(String, BindingId)> {
        if depth > MAX_ROUTER_DEPTH {
            return None;
        }
        let type_name = self.resolve_struct_name(file, type_name, depth)?;
        let decl = self.find_struct_in_package(file, &type_name)?;
        let key = (decl.file, decl.name.clone());
        if !visiting.insert(key.clone()) {
            return None;
        }
        let mut found = None;
        for raw in &decl.fields {
            if let Some((name, offset)) = raw.names.iter().find(|(name, _)| name == field) {
                found = Some((
                    raw.type_text.clone(),
                    BindingId::new(decl.file, *offset, name.clone()),
                ));
                break;
            }
        }
        if found.is_none() {
            for raw in &decl.fields {
                if !raw.names.is_empty() {
                    continue;
                }
                let Some(base) = leading_type_name(&raw.type_text) else {
                    continue;
                };
                if let Some(hit) = self.struct_field_type(file, &base, field, depth + 1, visiting) {
                    found = Some(hit);
                    break;
                }
            }
        }
        visiting.remove(&key);
        found
    }

    fn struct_has_method(&self, file: usize, type_name: &str, method: &str) -> bool {
        let Some(type_name) = self.resolve_struct_name(file, type_name, 0) else {
            return false;
        };
        self.package_file_indices(file).into_iter().any(|index| {
            self.files[index].funcs.iter().any(|func| {
                func.name.as_deref() == Some(method)
                    && func.receiver.as_deref() == Some(type_name.as_str())
            })
        })
    }

    /// Whether a Go type expression names a router, directly or through a
    /// same-package alias / named type / embedded router.
    fn type_mentions_router(&self, file: usize, text: &str, depth: usize) -> bool {
        if depth > MAX_ROUTER_DEPTH {
            return false;
        }
        if mentions_router_type(text) {
            return true;
        }
        let Some(name) = leading_type_name(text) else {
            return false;
        };
        if let Some((alias_file, alias)) = self.find_type_alias(file, &name)
            && alias != text
            && self.type_mentions_router(alias_file, alias, depth + 1)
        {
            return true;
        }
        if let Some(decl) = self.find_struct_in_package(file, &name) {
            for raw in &decl.fields {
                if raw.names.is_empty()
                    && self.type_mentions_router(file, &raw.type_text, depth + 1)
                {
                    return true;
                }
            }
        }
        false
    }

    /// Declared type of a binding: parameter/receiver type, composite-literal
    /// initializer (`s := &Server{...}`), or a plain `var s *Server` line.
    fn binding_declared_type(&self, binding: &BindingId) -> Option<String> {
        let file = &self.files[binding.file];
        for func in &file.funcs {
            for param in func.params.iter().chain(func.receiver_param.iter()) {
                if param.offset == binding.offset {
                    return Some(param.type_text.clone());
                }
            }
        }
        if let Some(event) = file
            .bindings
            .iter()
            .find(|event| event.offset == binding.offset)
            && let Some((start, _end)) = event.init
            && let Some(name) = leading_composite_type(file.masked(), start)
        {
            return Some(name);
        }
        if let Some(var) = file
            .top_vars
            .iter()
            .find(|var| var.offset == binding.offset)
            && let Some((start, _end)) = var.init
            && let Some(name) = leading_composite_type(file.masked(), start)
        {
            return Some(name);
        }
        line_declared_type(file, binding.offset)
    }

    /// Resolve a call receiver, including struct-field selectors such as
    /// `s.mux`. A selector that could name a router field but cannot be
    /// resolved is [`ReceiverOutcome::Unresolved`], never silently dropped.
    /// `callee` decides what "could name a router" means: router-specific
    /// calls (`Handle`, `HandleFunc`, `Method`, `Route`, `Mount`, `Group`)
    /// fail closed on an uninspectable type, while `Get`/`Post`/... stay
    /// quiet so `r.URL.Query().Get("q")` is not reported.
    pub(super) fn resolve_receiver(
        &mut self,
        file: usize,
        receiver: &ReceiverExpr,
        use_offset: usize,
        callee: &str,
    ) -> ReceiverOutcome {
        let router_specific = matches!(
            callee.to_ascii_lowercase().as_str(),
            "handle" | "handlefunc" | "method" | "methodfunc" | "route" | "mount" | "group"
        );
        let uninspectable = || {
            if router_specific {
                ReceiverOutcome::Unresolved
            } else {
                ReceiverOutcome::NotRouter
            }
        };
        let base = self.resolve_binding(file, &receiver.base, use_offset);
        // `http.DefaultServeMux.HandleFunc(...)` registers on the standard
        // library's root mux. `http` must not be shadowed by a local binding.
        if receiver.base == "http"
            && base.is_none()
            && receiver.fields.len() == 1
            && receiver.fields[0].0 == "DefaultServeMux"
        {
            return ReceiverOutcome::Router(BindingId::new(
                file,
                receiver.fields[0].1,
                "http.DefaultServeMux",
            ));
        }
        if receiver.fields.is_empty() {
            return match base {
                Some(binding) if self.binding_is_router(&binding) => {
                    ReceiverOutcome::Router(binding)
                }
                _ => ReceiverOutcome::NotRouter,
            };
        }
        let Some(base_binding) = base else {
            return uninspectable();
        };
        let Some(base_type) = self.binding_declared_type(&base_binding) else {
            return uninspectable();
        };
        let mut current_type = base_type;
        for (index, (field, _offset)) in receiver.fields.iter().enumerate() {
            let Some(type_name) = unqualified_type_name(&current_type) else {
                // A selector on an interface or imported type: not a router
                // field we can inspect (`r.URL`, `r.Header`, `s.Mux` from
                // another package).
                return uninspectable();
            };
            let Some(struct_name) = self.resolve_struct_name(file, &type_name, 0) else {
                // Unknown or cyclic alias: fail closed for router calls.
                return uninspectable();
            };
            match self.struct_field_type(file, &struct_name, field, 0, &mut HashSet::new()) {
                Some((field_type, field_binding)) => {
                    if index + 1 == receiver.fields.len() {
                        if self.type_mentions_router(file, &field_type, 0) {
                            return ReceiverOutcome::Router(field_binding);
                        }
                        // A field whose type comes from an unscanned package
                        // (`custom.Router`) cannot be inspected: fail closed
                        // for router-specific calls, stay quiet otherwise.
                        if router_specific && field_type.contains('.') {
                            return ReceiverOutcome::Unresolved;
                        }
                        return ReceiverOutcome::NotRouter;
                    }
                    current_type = field_type;
                }
                None => {
                    if self.struct_has_method(file, &struct_name, field) {
                        return ReceiverOutcome::NotRouter;
                    }
                    return uninspectable();
                }
            }
        }
        ReceiverOutcome::NotRouter
    }

    /// Parse a bare selector expression (`s.r`, `a.b.c`) into a receiver, or
    /// `None` when it has calls, indexing or other non-selector parts.
    fn receiver_expr_from_range(
        &self,
        file: usize,
        start: usize,
        end: usize,
    ) -> Option<ReceiverExpr> {
        let masked = self.files[file].masked();
        let (mut start, end) = trim_range(masked, start, end);
        if masked.as_bytes().get(start) == Some(&b'&') {
            start = skip_ws(masked, start + 1);
        }
        let (base, base_end) = ident_at(masked, start)?;
        let mut fields = Vec::new();
        let mut cursor = base_end;
        loop {
            let dot = skip_ws(masked, cursor);
            if dot >= end {
                break;
            }
            if masked.as_bytes().get(dot) != Some(&b'.') {
                return None;
            }
            let field_start = skip_ws(masked, dot + 1);
            let (field, field_end) = ident_at(masked, field_start)?;
            let after = skip_ws(masked, field_end);
            if after < end && masked.as_bytes().get(after) == Some(&b'(') {
                return None;
            }
            fields.push((field.to_owned(), field_start));
            cursor = field_end;
        }
        if fields.is_empty() || skip_ws(masked, cursor) < end {
            return None;
        }
        Some(ReceiverExpr {
            base: base.to_owned(),
            fields,
        })
    }

    /// Router binding named by a mount-target selector (`s.r`), when the
    /// struct field resolves.
    pub(super) fn resolve_selector_binding(
        &mut self,
        file: usize,
        start: usize,
        end: usize,
    ) -> Option<BindingId> {
        let expr = self.receiver_expr_from_range(file, start, end)?;
        match self.resolve_receiver(file, &expr, start, "mount") {
            ReceiverOutcome::Router(binding) => Some(binding),
            _ => None,
        }
    }

    /// First known prefix of a router, for exclusion paths.
    pub(super) fn known_prefix(&mut self, binding: &BindingId) -> String {
        self.prefixes(binding)
            .prefixes
            .into_iter()
            .next()
            .unwrap_or_default()
    }

    pub(super) fn prefixes(&mut self, binding: &BindingId) -> PrefixOutcome {
        let root = self.find(binding);
        if let Some(outcome) = self.prefix_memo.get(&root) {
            return outcome.clone();
        }
        if !self.prefix_visiting.insert(root.clone()) {
            return PrefixOutcome {
                prefixes: BTreeSet::new(),
                fail_closed: true,
            };
        }
        let outcome = self.compute_prefixes(&root);
        self.prefix_visiting.remove(&root);
        self.prefix_memo.insert(root, outcome.clone());
        outcome
    }

    fn compute_prefixes(&mut self, root: &BindingId) -> PrefixOutcome {
        let info = self.info.get(root).cloned().unwrap_or_default();
        if info.edges.is_empty() {
            if info.targeted {
                return PrefixOutcome {
                    prefixes: BTreeSet::new(),
                    fail_closed: true,
                };
            }
            let mut prefixes = BTreeSet::new();
            prefixes.insert(String::new());
            return PrefixOutcome {
                prefixes,
                fail_closed: false,
            };
        }
        let mut prefixes = BTreeSet::new();
        let mut fail_closed = false;
        for (parent, prefix) in &info.edges {
            let parent_outcome = self.prefixes(parent);
            if parent_outcome.fail_closed || parent_outcome.prefixes.is_empty() {
                fail_closed = true;
                continue;
            }
            for parent_prefix in parent_outcome.prefixes {
                if prefixes.len() >= MAX_PREFIXES_PER_ROUTER || self.budget == 0 {
                    let reason = if prefixes.len() >= MAX_PREFIXES_PER_ROUTER {
                        "mount_prefix_limit_exceeded"
                    } else {
                        "mount_prefix_budget_exhausted"
                    };
                    self.prefix_limit_exclusions
                        .insert((join_prefix(&parent_prefix, prefix), reason));
                    fail_closed = true;
                    break;
                }
                if prefixes.insert(join_prefix(&parent_prefix, prefix)) {
                    self.budget = self.budget.saturating_sub(1);
                }
            }
        }
        if prefixes.is_empty() {
            fail_closed = true;
        }
        PrefixOutcome {
            prefixes,
            fail_closed,
        }
    }
}

/// Router-ish Go type spellings used to validate a call receiver.
fn mentions_router_type(text: &str) -> bool {
    [
        "chi.Router",
        "chi.Mux",
        "http.ServeMux",
        "http.Router",
        "*chi.Mux",
        "*http.ServeMux",
    ]
    .iter()
    .any(|spelling| text.contains(spelling))
}

/// Type name that belongs to the current package: a qualified type
/// (`http.ResponseWriter`, `pkg.Model`) is an imported type we cannot inspect
/// structurally.
fn unqualified_type_name(text: &str) -> Option<String> {
    if text.contains('.') {
        return None;
    }
    leading_type_name(text)
}

/// Type written directly after an identifier on its line (`var s *Server`, or
/// `s *Server` inside a `var (...)` block). `None` for initializers, selectors
/// and comma-separated declarations.
fn line_declared_type(file: &ParsedFile, offset: usize) -> Option<String> {
    let masked = file.masked();
    let line_end = masked[offset..]
        .find('\n')
        .map_or(masked.len(), |index| offset + index);
    let (_name, name_end) = ident_at(masked, offset)?;
    if name_end > line_end {
        return None;
    }
    let rest = masked[name_end..line_end].trim();
    if rest.is_empty() || rest.starts_with(['=', ':', '.', ',', ')']) {
        return None;
    }
    Some(rest.to_owned())
}

pub(super) fn word_boundary(text: &str, start: usize, word: &str) -> bool {
    let end = start + word.len();
    text[..start]
        .chars()
        .next_back()
        .is_none_or(|ch| !is_go_ident_char(ch))
        && text[end..]
            .chars()
            .next()
            .is_none_or(|ch| !is_go_ident_char(ch))
}

pub(super) fn parent_dir(rel: &str) -> String {
    rel.rsplit_once('/').map_or(".", |(dir, _)| dir).to_owned()
}

/// Repo-relative directory an import path refers to: the `go.mod` module
/// prefix is stripped exactly, otherwise a unique repo-directory suffix match
/// is accepted.
pub(super) fn dir_for_import_path(
    files: &[ParsedFile],
    module_path: Option<&str>,
    import_path: &str,
) -> Option<String> {
    if let Some(module) = module_path {
        if import_path == module {
            return Some(".".to_owned());
        }
        if let Some(rest) = import_path.strip_prefix(&format!("{module}/")) {
            return Some(rest.trim_end_matches('/').to_owned());
        }
    }
    let mut candidates: Vec<String> = files
        .iter()
        .map(|file| parent_dir(&file.rel))
        .filter(|dir| {
            dir != "."
                && (import_path == dir
                    || import_path.ends_with(&format!("/{dir}"))
                    || dir.ends_with(import_path))
        })
        .collect();
    candidates.sort();
    candidates.dedup();
    match candidates.len() {
        1 => candidates.pop(),
        _ => None,
    }
}

pub(super) fn normalize_prefix(prefix: &str) -> String {
    let trimmed = prefix.trim();
    if trimmed == "/" || trimmed.is_empty() {
        return String::new();
    }
    trimmed.trim_end_matches('/').to_owned()
}

pub(super) fn join_prefix(prefix: &str, mount: &str) -> String {
    let prefix = prefix.trim_end_matches('/');
    let mount = mount.trim_matches('/');
    match (prefix.is_empty(), mount.is_empty()) {
        (true, true) => String::new(),
        (true, false) => format!("/{mount}"),
        (false, true) => prefix.to_owned(),
        (false, false) => format!("{prefix}/{mount}"),
    }
}

pub(super) fn join_route_paths(prefix: &str, path: &str) -> String {
    let prefix = prefix.trim_end_matches('/');
    let path = path.trim_start_matches('/');
    if path.is_empty() {
        return if prefix.is_empty() {
            "/".to_owned()
        } else {
            format!("{prefix}/")
        };
    }
    if prefix.is_empty() {
        format!("/{path}")
    } else {
        format!("{prefix}/{path}")
    }
}

/// First parameter of a `func(r chi.Router) { ... }` closure argument.
pub(super) fn closure_param(masked: &str, start: usize, end: usize) -> Option<(String, usize)> {
    let (start, end) = trim_range(masked, start, end);
    if !masked[start..end].starts_with("func") {
        return None;
    }
    let after = skip_ws(masked, start + "func".len());
    if masked.as_bytes().get(after) != Some(&b'(') {
        return None;
    }
    let params = parse_params(masked, after);
    params
        .into_iter()
        .next()
        .filter(|param| !param.name.is_empty())
        .map(|param| (param.name, param.offset))
}

impl<'a> RouterGraph<'a> {
    /// Every router binding a mount-target expression can statically reach
    /// (used to fail those routers closed when the mount itself is unresolved).
    pub(super) fn collect_bindings(
        &mut self,
        file: usize,
        start: usize,
        end: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
        out: &mut BTreeSet<BindingId>,
    ) {
        if depth > MAX_ROUTER_DEPTH {
            return;
        }
        let masked = self.files[file].masked().to_owned();
        let (start, end) = trim_range(&masked, start, end);
        if start >= end {
            return;
        }
        let mut text = masked[start..end].trim();
        while text.starts_with('(') && text.ends_with(')') {
            text = text[1..text.len() - 1].trim();
        }
        if let Some(rest) = text.strip_prefix('&') {
            let offset = end - rest.len();
            self.collect_bindings(file, offset, end, depth + 1, visiting, out);
            return;
        }
        let bytes = text.as_bytes();
        let Some((first, first_end)) = ident_at(text, 0) else {
            return;
        };
        let after = skip_ws(text, first_end);
        if bytes.get(after) == Some(&b'.') {
            let second_start = skip_ws(text, after + 1);
            let Some((second, second_end)) = ident_at(text, second_start) else {
                return;
            };
            let is_call = bytes.get(skip_ws(text, second_end)) == Some(&b'(');
            if first == "chi" && second == "NewRouter" {
                return;
            }
            if matches!(second, "With" | "Group") {
                if let Some(binding) = self.resolve_binding(file, first, start) {
                    out.insert(binding);
                }
                return;
            }
            if !is_call
                && let Some(expr) = self.receiver_expr_from_range(file, start, end)
                && let ReceiverOutcome::Router(binding) =
                    self.resolve_receiver(file, &expr, start, "mount")
            {
                out.insert(binding);
                return;
            }
            if let Some(dir) = self.import_dir(file, first) {
                self.collect_package_member(&dir, second, depth + 1, visiting, out);
            }
            let _ = is_call;
            return;
        }
        if bytes.get(after) == Some(&b'(') {
            let func = self.files[file]
                .funcs
                .iter()
                .find(|func| func.name.as_deref() == Some(first) && func.receiver.is_none())
                .cloned();
            if let Some(func) = func {
                self.collect_function_returns(&func, depth + 1, visiting, out);
            }
            return;
        }
        if let Some(binding) = self.resolve_binding(file, first, start) {
            out.insert(binding);
        }
    }

    fn collect_package_member(
        &mut self,
        dir: &str,
        name: &str,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
        out: &mut BTreeSet<BindingId>,
    ) {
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
                out.insert(BindingId::new(*file_index, var.offset, name));
                return;
            }
        }
        for file_index in &files {
            if let Some(func) = self.files[*file_index]
                .funcs
                .iter()
                .find(|func| func.name.as_deref() == Some(name) && func.receiver.is_none())
            {
                let func = func.clone();
                self.collect_function_returns(&func, depth + 1, visiting, out);
                return;
            }
        }
    }

    fn collect_function_returns(
        &mut self,
        func: &FuncDecl,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
        out: &mut BTreeSet<BindingId>,
    ) {
        let key = (func.file, func.start);
        if !visiting.insert(key) {
            return;
        }
        for (start, end) in self.function_return_ranges(func) {
            self.collect_bindings(func.file, start, end, depth + 1, visiting, out);
        }
        visiting.remove(&key);
    }

    /// Expression ranges of every `return <expr>` in a function body.
    fn function_return_ranges(&self, func: &FuncDecl) -> Vec<(usize, usize)> {
        let (Some(open), Some(close)) = (func.body_open, func.body_close) else {
            return Vec::new();
        };
        let masked = self.files[func.file].masked();
        let body = &masked[open + 1..close];
        let mut ranges = Vec::new();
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
            ranges.push((open + 1 + expr_start, open + 1 + expr_end));
            i = expr_end;
        }
        ranges
    }
}
