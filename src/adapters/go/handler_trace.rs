//! Local binding tracing, call-site propagation, type inference, and handler helpers.

use super::*;

impl HandlerResolver<'_> {
    pub(super) fn find_local(
        &self,
        file_index: usize,
        name: &str,
        use_offset: usize,
    ) -> Option<LocalRef> {
        let file = &self.files[file_index];
        let enclosing = enclosing_funcs(file, use_offset);
        let use_depth = brace_depth_at(file.masked(), use_offset);
        for &func_index in &enclosing {
            let func = &file.funcs[func_index];
            let Some((body_open, body_close)) = func.body_open.zip(func.body_close) else {
                continue;
            };
            let event = file
                .bindings
                .iter()
                .filter(|event| {
                    event.name == name
                        && event.offset >= body_open
                        && event.offset < body_close
                        && event.offset <= use_offset
                        && use_offset < event.scope_end
                        && event.depth <= use_depth
                })
                .max_by_key(|event| event.offset);
            if let Some(event) = event {
                return Some(LocalRef::Binding(event.clone()));
            }
            if let Some(param_index) = func.params.iter().position(|param| param.name == name) {
                return Some(LocalRef::Param(func_index, param_index));
            }
            if let Some(param) = &func.receiver_param
                && param.name == name
            {
                // The method receiver is a value, never a handler reference.
                return Some(LocalRef::Receiver);
            }
        }
        None
    }

    pub(super) fn trace_param(
        &mut self,
        file_index: usize,
        func_index: usize,
        param_index: usize,
        depth: usize,
    ) -> HandlerTrace {
        let func = self.files[file_index].funcs[func_index].clone();
        let key = TraceKey::Param(
            file_index,
            func.start,
            param_index,
            self.param_subst.clone(),
        );
        if !self.visiting.insert(key.clone()) {
            return HandlerTrace::Unresolved;
        }
        let outcome = if func.name.is_some() {
            let mut resolved: Option<(usize, usize)> = None;
            // `Some(None)` records a closure with no scanned declaration
            // (`Closure(None)`); `Some(Some(func))` records its identity.
            let mut closure: Option<Option<FuncDecl>> = None;
            let mut conflict = false;
            for site in self.find_call_sites(&func) {
                let Some(&(arg_start, arg_end)) = site.args.get(param_index) else {
                    continue;
                };
                match self.trace(site.file, arg_start, arg_end, depth + 1) {
                    HandlerTrace::Decl(file, func) => {
                        if closure.is_some() {
                            conflict = true;
                            break;
                        }
                        if let Some(existing) = resolved {
                            if existing != (file, func) {
                                conflict = true;
                                break;
                            }
                        } else {
                            resolved = Some((file, func));
                        }
                    }
                    HandlerTrace::Closure(func) => {
                        let identity = func.as_ref().map(|func| (func.file, func.start));
                        match &closure {
                            Some(existing) => {
                                let existing_identity =
                                    existing.as_ref().map(|func| (func.file, func.start));
                                if existing_identity != identity {
                                    conflict = true;
                                    break;
                                }
                            }
                            None => {
                                if resolved.is_some() {
                                    conflict = true;
                                    break;
                                }
                                closure = Some(func);
                            }
                        }
                    }
                    HandlerTrace::Unresolved => {}
                }
            }
            if conflict {
                HandlerTrace::Unresolved
            } else {
                match resolved {
                    Some((file, func)) => HandlerTrace::Decl(file, func),
                    None => closure.flatten().map_or(HandlerTrace::Unresolved, |func| {
                        HandlerTrace::Closure(Some(func))
                    }),
                }
            }
        } else {
            HandlerTrace::Unresolved
        };
        self.visiting.remove(&key);
        outcome
    }

    pub(super) fn find_call_sites(&self, func: &FuncDecl) -> Vec<CallSite> {
        let Some(name) = &func.name else {
            return Vec::new();
        };
        let mut sites = Vec::new();
        let decl_file = &self.files[func.file];
        let dir = parent_dir(&decl_file.rel);
        let package = &decl_file.package;
        if let Some(receiver_type) = &func.receiver {
            for (file_index, file_calls) in self.calls.iter().enumerate() {
                let file = &self.files[file_index];
                if parent_dir(&file.rel) != dir || &file.package != package {
                    continue;
                }
                for call in file_calls {
                    if call.callee != *name {
                        continue;
                    }
                    let Some(receiver) = &call.receiver else {
                        continue;
                    };
                    if !receiver.fields.is_empty() {
                        continue;
                    }
                    if self
                        .infer_var_type(file_index, &receiver.base, call.dot, 0)
                        .as_deref()
                        == Some(receiver_type.as_str())
                    {
                        sites.push(CallSite {
                            file: file_index,
                            args: call.args.clone(),
                        });
                    }
                }
            }
            return sites;
        }
        for (file_index, file) in self.files.iter().enumerate() {
            if parent_dir(&file.rel) != dir || &file.package != package {
                continue;
            }
            let masked = file.masked();
            let bytes = masked.as_bytes();
            let mut i = 0usize;
            while i < bytes.len() {
                if !bytes[i..].starts_with(name.as_bytes()) {
                    i += 1;
                    continue;
                }
                if !word_boundary(masked, i, name) {
                    i += name.len();
                    continue;
                }
                let after = skip_ws(masked, i + name.len());
                if bytes.get(after) != Some(&b'(') {
                    i += name.len();
                    continue;
                }
                // A function or method declaration (`func name(...)`,
                // `func (r *T) name(...)`) is not a call site.
                if file.funcs.iter().any(|decl| {
                    decl.name.as_deref() == Some(name.as_str())
                        && decl.start <= i
                        && i <= decl.signature_end
                }) {
                    i += name.len();
                    continue;
                }
                // A call shadowed by a local variable or parameter is not a
                // call to the package function.
                if self.find_local(file_index, name, i).is_some() {
                    i += name.len();
                    continue;
                }
                let mut prev = i;
                while prev > 0 && bytes[prev - 1].is_ascii_whitespace() {
                    prev -= 1;
                }
                // A selector method call (`a.register(...)`) is not a
                // package-function call. Do not treat a preceding `)` from a
                // previous statement as attachment: `NewServeMux()\nregister(...)`
                // is still a call to the package function.
                if prev > 0 && bytes[prev - 1] == b'.' {
                    i += name.len();
                    continue;
                }
                if prev > 0 {
                    let mut word_start = prev;
                    while word_start > 0 && is_go_ident_byte(bytes[word_start - 1]) {
                        word_start -= 1;
                    }
                    if word_start < prev && &masked[word_start..prev] == "func" {
                        i += name.len();
                        continue;
                    }
                }
                if let Some(close) = matching_delim(masked, after, b'(', b')') {
                    sites.push(CallSite {
                        file: file_index,
                        args: split_top_level(masked, after + 1, close),
                    });
                    i = close + 1;
                    continue;
                }
                i += name.len();
            }
        }
        sites
    }

    pub(super) fn trace_binding(
        &mut self,
        file_index: usize,
        event: &BindingEvent,
        depth: usize,
    ) -> HandlerTrace {
        let Some((init_start, init_end)) = event.init else {
            return HandlerTrace::Unresolved;
        };
        let (lhs_index, lhs_count, rhs_multi, selected) = {
            let masked = self.files[file_index].masked();
            let (lhs_index, lhs_count) = binding_lhs_position(masked, event);
            let (start, end) = trim_range(masked, init_start, init_end);
            let parts = split_top_level(masked, start, end);
            let rhs_multi = lhs_count > 1 && parts.len() > 1;
            let selected = if rhs_multi {
                parts
                    .get(lhs_index)
                    .map(|&(part_start, part_end)| trim_range(masked, part_start, part_end))
            } else {
                None
            };
            (lhs_index, lhs_count, rhs_multi, selected)
        };
        if rhs_multi {
            return match selected {
                Some((start, end)) => self.trace(file_index, start, end, depth + 1),
                None => HandlerTrace::Unresolved,
            };
        }
        let init_text = {
            let masked = self.files[file_index].masked();
            let (start, end) = trim_range(masked, init_start, init_end);
            masked[start..end].trim().to_owned()
        };
        if init_text.is_empty() {
            return HandlerTrace::Unresolved;
        }
        if let Some(call) = parse_handler_call(&init_text) {
            let (trim_start, _) = {
                let masked = self.files[file_index].masked();
                trim_range(masked, init_start, init_end)
            };
            let callee = &init_text[..call.callee_end];
            let args: Vec<(usize, usize)> = call
                .args
                .iter()
                .map(|(arg_start, arg_end)| (trim_start + arg_start, trim_start + arg_end))
                .collect();
            let callee_offset = trim_start + call.callee_end;
            let value_index = if lhs_count > 1 { lhs_index } else { 0 };
            return self.trace_call_value(
                file_index,
                callee_offset,
                callee,
                &args,
                depth,
                value_index,
            );
        }
        if lhs_count > 1 {
            return HandlerTrace::Unresolved;
        }
        let (start, end) = {
            let masked = self.files[file_index].masked();
            trim_range(masked, init_start, init_end)
        };
        self.trace(file_index, start, end, depth + 1)
    }

    pub(super) fn trace_return_value(
        &mut self,
        file_index: usize,
        func_index: usize,
        value_index: usize,
        depth: usize,
    ) -> HandlerTrace {
        let Some((body_open, body_close)) = self.files[file_index].funcs[func_index]
            .body_open
            .zip(self.files[file_index].funcs[func_index].body_close)
        else {
            return HandlerTrace::Unresolved;
        };
        let candidates: Vec<(usize, usize)> = {
            let masked = self.files[file_index].masked();
            let bytes = masked.as_bytes();
            let mut out = Vec::new();
            let mut i = body_open;
            while i < body_close.min(bytes.len()) {
                if !bytes[i..].starts_with(b"return") || !word_boundary(masked, i, "return") {
                    i += 1;
                    continue;
                }
                let after = i + "return".len();
                if enclosing_funcs(&self.files[file_index], i).first() != Some(&func_index) {
                    i = after;
                    continue;
                }
                let expr_start = skip_ws(masked, after);
                let expr_end = expression_end(masked, expr_start);
                let parts = split_top_level(masked, expr_start, expr_end);
                if let Some(&(part_start, part_end)) = parts.get(value_index) {
                    let (part_start, part_end) = trim_range(masked, part_start, part_end);
                    if part_start < part_end && masked[part_start..part_end].trim() != "nil" {
                        out.push((part_start, part_end));
                    }
                }
                i = expr_end.max(after);
            }
            out
        };
        let mut resolved: Option<(usize, usize)> = None;
        let mut closure: Option<Option<FuncDecl>> = None;
        for (start, end) in candidates {
            match self.trace(file_index, start, end, depth + 1) {
                HandlerTrace::Decl(file, func) => {
                    if closure.is_some() {
                        return HandlerTrace::Unresolved;
                    }
                    if let Some(existing) = resolved {
                        if existing != (file, func) {
                            return HandlerTrace::Unresolved;
                        }
                    } else {
                        resolved = Some((file, func));
                    }
                }
                HandlerTrace::Closure(func) => {
                    let identity = func.as_ref().map(|func| (func.file, func.start));
                    match &closure {
                        Some(existing) => {
                            let existing_identity =
                                existing.as_ref().map(|func| (func.file, func.start));
                            if existing_identity != identity {
                                return HandlerTrace::Unresolved;
                            }
                        }
                        None => {
                            if resolved.is_some() {
                                return HandlerTrace::Unresolved;
                            }
                            closure = Some(func);
                        }
                    }
                }
                HandlerTrace::Unresolved => return HandlerTrace::Unresolved,
            }
        }
        match resolved {
            Some((file, func)) => HandlerTrace::Decl(file, func),
            None => closure.flatten().map_or(HandlerTrace::Unresolved, |func| {
                HandlerTrace::Closure(Some(func))
            }),
        }
    }

    pub(super) fn infer_var_type(
        &self,
        file_index: usize,
        name: &str,
        use_offset: usize,
        depth: usize,
    ) -> Option<String> {
        if depth > MAX_HANDLER_TRACE_DEPTH {
            return None;
        }
        let file = &self.files[file_index];
        let enclosing = enclosing_funcs(file, use_offset);
        let use_depth = brace_depth_at(file.masked(), use_offset);
        for &func_index in &enclosing {
            let func = &file.funcs[func_index];
            let Some((body_open, body_close)) = func.body_open.zip(func.body_close) else {
                continue;
            };
            let event = file
                .bindings
                .iter()
                .filter(|event| {
                    event.name == name
                        && event.offset >= body_open
                        && event.offset < body_close
                        && event.offset <= use_offset
                        && use_offset < event.scope_end
                        && event.depth <= use_depth
                })
                .max_by_key(|event| event.offset);
            if let Some(event) = event {
                let (init_start, init_end) = event.init?;
                return self.infer_init_type(file_index, event, init_start, init_end, depth);
            }
            if let Some(param) = &func.receiver_param
                && param.name == name
            {
                return leading_type_name(&param.type_text);
            }
            if let Some(param) = func.params.iter().find(|param| param.name == name) {
                return leading_type_name(&param.type_text);
            }
        }
        let var = file.top_vars.iter().find(|var| var.name == name)?;
        let (start, end) = var.init?;
        let masked = file.masked();
        let (start, end) = trim_range(masked, start, end);
        if start >= end {
            return None;
        }
        leading_composite_type(masked, start)
    }

    fn infer_init_type(
        &self,
        file_index: usize,
        event: &BindingEvent,
        init_start: usize,
        init_end: usize,
        depth: usize,
    ) -> Option<String> {
        let masked = self.files[file_index].masked();
        let (init_start, init_end) = trim_range(masked, init_start, init_end);
        let text = masked[init_start..init_end].trim().to_owned();
        if text.is_empty() || text.starts_with("func") {
            return None;
        }
        if let Some(call) = parse_handler_call(&text) {
            let (lhs_index, lhs_count) = binding_lhs_position(masked, event);
            let callee = &text[..call.callee_end];
            let value_index = if lhs_count > 1 { lhs_index } else { 0 };
            if let Some((name, name_start)) = trailing_ident(callee)
                && name_start > 0
            {
                let head = callee[..name_start].trim().trim_end_matches('.').trim();
                if let Some((head, _)) = trailing_ident(head)
                    && self.files[file_index].imports.contains_key(&head)
                    && matches!(name.as_str(), "HandlerFunc" | "Handler")
                {
                    return Some(format!("{head}.{name}"));
                }
            }
            let (decl_file, decl_index) = self.resolve_callee_decl(
                file_index,
                callee,
                init_start + call.callee_end,
                depth + 1,
            )?;
            let func = &self.files[decl_file].funcs[decl_index];
            let types = func_result_types(&self.files[decl_file], func);
            return types.get(value_index).and_then(|ty| leading_type_name(ty));
        }
        if let Some(ty) = leading_composite_type(masked, init_start) {
            return Some(ty);
        }
        if let Some((name, name_end)) = ident_at(&text, 0)
            && name_end == text.len()
        {
            return self.infer_var_type(file_index, name, init_start, depth + 1);
        }
        None
    }

    pub(super) fn lookup_method(
        &self,
        file_index: usize,
        type_name: &str,
        name: &str,
    ) -> Option<(usize, usize)> {
        if type_name.contains('.') {
            // A qualified receiver type (`http.Handler`, `other.Server`)
            // belongs to another package (or is an interface whose concrete
            // type is dynamic): never match a same-named local type.
            return None;
        }
        let candidates = self.index.get(name)?;
        let dir = parent_dir(&self.files[file_index].rel);
        let package = &self.files[file_index].package;
        candidates.iter().copied().find(|(file, func)| {
            self.files[*file].funcs[*func].receiver.as_deref() == Some(type_name)
                && parent_dir(&self.files[*file].rel) == dir
                && &self.files[*file].package == package
        })
    }

    pub(super) fn lookup_free_func(&self, file_index: usize, name: &str) -> Option<(usize, usize)> {
        let candidates = self.index.get(name)?;
        let dir = parent_dir(&self.files[file_index].rel);
        let package = &self.files[file_index].package;
        candidates.iter().copied().find(|(file, func)| {
            self.files[*file].funcs[*func].receiver.is_none()
                && parent_dir(&self.files[*file].rel) == dir
                && &self.files[*file].package == package
        })
    }
}

/// Enclosing functions of `offset` in `file`, innermost first.
fn enclosing_funcs(file: &ParsedFile, offset: usize) -> Vec<usize> {
    let mut funcs: Vec<(usize, usize)> = file
        .funcs
        .iter()
        .enumerate()
        .filter_map(|(index, func)| {
            let open = func.body_open?;
            let close = func.body_close?;
            (open <= offset && offset <= close).then_some((open, index))
        })
        .collect();
    funcs.sort_by_key(|(open, _)| std::cmp::Reverse(*open));
    funcs.into_iter().map(|(_, index)| index).collect()
}

/// Position and count of a binding's name in a comma-separated assignment or
/// declaration LHS (`a, b := f()` -> `b` is index 1 of 2).
fn binding_lhs_position(masked: &str, event: &BindingEvent) -> (usize, usize) {
    let Some((init_start, _)) = event.init else {
        return (0, 1);
    };
    let bytes = masked.as_bytes();
    let mut i = init_start;
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    if i == 0 || bytes[i - 1] != b'=' {
        return (0, 1);
    }
    i -= 1;
    while i > 0 && (bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b':') {
        i -= 1;
    }
    let lhs_end = i;
    let mut lhs_start = lhs_end;
    while lhs_start > 0 {
        let prev = bytes[lhs_start - 1];
        if prev == b'\n' {
            // Continue across a line break directly after a comma
            // (`h,\n\ts.handler = ...`).
            let mut before = lhs_start - 1;
            while before > 0 && bytes[before - 1].is_ascii_whitespace() {
                before -= 1;
            }
            if before > 0 && bytes[before - 1] == b',' {
                lhs_start -= 1;
                continue;
            }
            break;
        }
        if matches!(prev, b';' | b'{' | b'}') {
            break;
        }
        lhs_start -= 1;
    }
    let lhs = &masked[lhs_start..lhs_end];
    let mut index = 0usize;
    let mut count = 0usize;
    for (start, end) in split_top_level(lhs, 0, lhs.len()) {
        let (start, end) = trim_range(lhs, start, end);
        if start >= end {
            continue;
        }
        if lhs_start + start == event.offset {
            index = count;
        }
        count += 1;
    }
    (index, count.max(1))
}

/// Resolve local true type aliases (`type RW = http.ResponseWriter`) used in
/// a handler signature, preserving pointer indirection and staying bounded and
/// cycle-safe. Returns the resolved type spelling together with the file index
/// whose imports qualify it (the alias-defining file, or `file_index` when no
/// alias was followed). Defined types (`type RW http.ResponseWriter`, no `=`)
/// are not aliases and are not resolved.
fn resolve_handler_type_alias(
    files: &[ParsedFile],
    file_index: usize,
    text: &str,
) -> (String, usize) {
    let mut current = strip_outer_parens(text).to_owned();
    let mut defining_file = file_index;
    let dir = parent_dir(&files[file_index].rel);
    let package = &files[file_index].package;
    for _ in 0..8 {
        let trimmed = strip_outer_parens(&current);
        let (stars, core) = split_leading_stars(trimmed);
        let Some((name, end)) = ident_at(core, 0) else {
            break;
        };
        if skip_ws(core, end) != core.len() {
            break;
        }
        let mut found = None;
        for (idx, file) in files.iter().enumerate() {
            if (idx == file_index || (parent_dir(&file.rel) == dir && &file.package == package))
                && file.true_aliases.contains(name)
                && let Some(alias) = file.type_aliases.get(name)
            {
                found = Some((alias.trim().to_owned(), idx));
                break;
            }
        }
        let Some((alias, alias_file)) = found else {
            break;
        };
        if alias == trimmed {
            break;
        }
        defining_file = alias_file;
        let alias = strip_outer_parens(alias.trim());
        let (alias_stars, alias_core) = split_leading_stars(alias);
        current = format!("{}{}", "*".repeat(stars + alias_stars), alias_core);
    }
    (current, defining_file)
}

/// Strip parentheses wrapping the whole type spelling (`(http.ResponseWriter)`
/// -> `http.ResponseWriter`), as permitted in Go type aliases.
fn strip_outer_parens(text: &str) -> &str {
    let mut current = text.trim();
    while current.starts_with('(')
        && matching_delim(current, 0, b'(', b')') == Some(current.len() - 1)
    {
        current = current[1..current.len() - 1].trim();
    }
    current
}

fn split_leading_stars(text: &str) -> (usize, &str) {
    let mut rest = text.trim();
    let mut count = 0usize;
    while let Some(stripped) = rest.strip_prefix('*') {
        count += 1;
        rest = stripped.trim_start();
    }
    (count, rest)
}

fn is_net_http_type(files: &[ParsedFile], file_index: usize, text: &str, type_name: &str) -> bool {
    let (stars, core) = split_leading_stars(text);
    if type_name == "Request" {
        if stars != 1 {
            return false;
        }
    } else if stars != 0 {
        return false;
    }
    let Some((pkg, rest)) = core.split_once('.') else {
        return false;
    };
    if rest.trim() != type_name {
        return false;
    }
    let pkg = pkg.trim();
    match files[file_index].imports.get(pkg) {
        Some(path) => path == "net/http",
        None => pkg == "http",
    }
}

/// Whether a declared function has the standard Go HTTP handler signature
/// `(http.ResponseWriter, *http.Request)` and no results (a function with the
/// handler parameters but a handler result is a factory, not a handler).
pub(super) fn looks_like_handler(files: &[ParsedFile], file_index: usize, func: &FuncDecl) -> bool {
    if func.generic
        || func.params.len() != 2
        || !func_result_types(&files[file_index], func).is_empty()
    {
        return false;
    }
    let (writer, writer_file) =
        resolve_handler_type_alias(files, file_index, &func.params[0].type_text);
    let (request, request_file) =
        resolve_handler_type_alias(files, file_index, &func.params[1].type_text);
    is_net_http_type(files, writer_file, &writer, "ResponseWriter")
        && is_net_http_type(files, request_file, &request, "Request")
}

/// Whether a declared type spelling names an HTTP handler value
/// (`http.Handler`, `http.HandlerFunc`, a local `Handler` type, or a
/// handler-signature function type).
pub(super) fn is_handler_type_text(text: &str) -> bool {
    let trimmed = text.trim().trim_start_matches('*').trim();
    let last = trimmed.rsplit('.').next().unwrap_or(trimmed);
    matches!(last, "Handler" | "HandlerFunc") || trimmed.starts_with("func(")
}

/// Declared result types of `func` in source order, with result names
/// stripped (`(*AtlasAPI, http.Handler, error)` -> `["*AtlasAPI",
/// "http.Handler", "error"]`).
pub(super) fn func_result_types(file: &ParsedFile, func: &FuncDecl) -> Vec<String> {
    let Some(body_open) = func.body_open else {
        return Vec::new();
    };
    let masked = file.masked();
    let bytes = masked.as_bytes();
    let mut cursor = skip_ws(masked, func.start + "func".len());
    if bytes.get(cursor) == Some(&b'(') {
        let Some(close) = matching_delim(masked, cursor, b'(', b')') else {
            return Vec::new();
        };
        cursor = skip_ws(masked, close + 1);
        if let Some((_, name_end)) = ident_at(masked, cursor) {
            cursor = skip_ws(masked, name_end);
            if bytes.get(cursor) == Some(&b'[')
                && let Some(close) = matching_delim(masked, cursor, b'[', b']')
            {
                cursor = skip_ws(masked, close + 1);
            }
            if bytes.get(cursor) == Some(&b'(')
                && let Some(close) = matching_delim(masked, cursor, b'(', b')')
            {
                cursor = skip_ws(masked, close + 1);
            }
        }
    } else if let Some((_, name_end)) = ident_at(masked, cursor) {
        cursor = skip_ws(masked, name_end);
        if bytes.get(cursor) == Some(&b'[')
            && let Some(close) = matching_delim(masked, cursor, b'[', b']')
        {
            cursor = skip_ws(masked, close + 1);
        }
        if bytes.get(cursor) == Some(&b'(')
            && let Some(close) = matching_delim(masked, cursor, b'(', b')')
        {
            cursor = skip_ws(masked, close + 1);
        }
    } else {
        return Vec::new();
    }
    if cursor >= body_open {
        return Vec::new();
    }
    let (result_start, result_end) = trim_range(masked, cursor, body_open);
    if result_start >= result_end {
        return Vec::new();
    }
    let (inner_start, inner_end) = if bytes.get(result_start) == Some(&b'(')
        && let Some(close) = matching_delim(masked, result_start, b'(', b')')
        && skip_ws(masked, close + 1) >= result_end
    {
        (result_start + 1, close)
    } else {
        (result_start, result_end)
    };
    parse_field_specs(masked, inner_start, inner_end)
        .into_iter()
        .map(|spec| spec.type_text)
        .collect()
}

pub(super) fn trailing_ident(text: &str) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && is_go_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    (start < end).then(|| (text[start..end].to_owned(), start))
}

/// Resolve `pkg.Name` where `pkg` is an import alias: search the imported
/// package's files only, never unrelated same-named functions elsewhere.
pub(super) fn resolve_imported_func(
    files: &[ParsedFile],
    module_path: Option<&str>,
    file_index: usize,
    alias: &str,
    name: &str,
) -> Option<(usize, usize)> {
    let import_path = files[file_index].imports.get(alias)?;
    let dir = dir_for_import_path(files, module_path, import_path)?;
    for (other_index, other) in files.iter().enumerate() {
        if parent_dir(&other.rel) != dir {
            continue;
        }
        for (func_index, func) in other.funcs.iter().enumerate() {
            if func.name.as_deref() == Some(name) && func.receiver.is_none() {
                return Some((other_index, func_index));
            }
        }
    }
    None
}
