//! Handler resolution entrypoint, trace types, and call/wrapper tracing.

use super::*;

// ---------------------------------------------------------------------------
// Handlers and schema seeds
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct HandlerResolution {
    pub(super) citation: Citation,
    pub(super) func: Option<FuncDecl>,
    pub(super) unknown: bool,
    /// Wrapper closures whose delegated handler was resolved; their own
    /// bodies may decode/encode additional payloads.
    pub(super) wrapper_closures: Vec<FuncDecl>,
}

pub(super) fn func_index(files: &[ParsedFile]) -> HashMap<String, Vec<(usize, usize)>> {
    let mut index: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    for (file_index, file) in files.iter().enumerate() {
        for (func_index, func) in file.funcs.iter().enumerate() {
            if let Some(name) = &func.name {
                index
                    .entry(name.clone())
                    .or_default()
                    .push((file_index, func_index));
            }
        }
    }
    index
}

/// Resolve a handler expression to the declaration actually passed to the
/// router registration call (issue #152).
///
/// Resolution is receiver- and binding-aware:
///
/// - a method value `s.publish` resolves through the receiver's declared type
///   (enclosing method receiver, parameter, or local composite literal) to the
///   matching method, never to a same-named method on another type;
/// - a bare identifier resolves as a local variable or parameter first,
///   tracing its initializer (through wrapper calls such as
///   `http.HandlerFunc(h)`) and, for parameters, the arguments passed at its
///   call sites;
/// - a multi-value assignment (`create, err := f(...)`) resolves through the
///   wrapper's handler argument or the callee's matching return expression;
/// - an imported package selector (`api.Get`) only searches that package, and
///   an unresolvable expression falls back to the operation citation.
pub(super) fn resolve_handler(
    files: &[ParsedFile],
    module_path: Option<&str>,
    index: &HashMap<String, Vec<(usize, usize)>>,
    calls: &[Vec<GoCall>],
    file_index: usize,
    expr: Option<(usize, usize)>,
    operation: &Citation,
) -> HandlerResolution {
    let Some((start, end)) = expr else {
        return HandlerResolution {
            citation: operation.clone(),
            func: None,
            unknown: true,
            wrapper_closures: Vec::new(),
        };
    };
    let mut resolver = HandlerResolver {
        files,
        module_path,
        index,
        calls,
        visiting: HashSet::new(),
        steps: 0,
        param_subst: Vec::new(),
        wrapper_closures: Vec::new(),
    };
    let outcome = resolver.trace(file_index, start, end, 0);
    let wrapper_closures = if matches!(&outcome, HandlerTrace::Unresolved) {
        Vec::new()
    } else {
        std::mem::take(&mut resolver.wrapper_closures)
    };
    match outcome {
        HandlerTrace::Decl(file, func_index) => {
            let decl = &files[file].funcs[func_index];
            HandlerResolution {
                citation: func_citation(&files[file], decl),
                func: Some(decl.clone()),
                unknown: false,
                wrapper_closures,
            }
        }
        HandlerTrace::Closure(func) => HandlerResolution {
            citation: operation.clone(),
            func,
            unknown: false,
            wrapper_closures,
        },
        HandlerTrace::Unresolved => HandlerResolution {
            citation: operation.clone(),
            func: None,
            unknown: true,
            wrapper_closures,
        },
    }
}

pub(super) const MAX_HANDLER_TRACE_DEPTH: usize = 16;
const MAX_HANDLER_TRACE_STEPS: usize = 4096;

#[derive(Debug, Clone)]
pub(super) enum HandlerTrace {
    /// Resolved to a declared function or method: `(file index, func index)`.
    Decl(usize, usize),
    /// An inline func literal (or `func`-prefixed expression): cited through
    /// the operation, with the closure kept for schema-seed analysis.
    Closure(Option<FuncDecl>),
    /// Not statically resolvable.
    Unresolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum TraceKey {
    Expr(usize, usize, usize, Vec<ParamFrame>),
    Param(usize, usize, usize, Vec<ParamFrame>),
}

#[derive(Debug, Clone)]
pub(super) enum LocalRef {
    /// Parameter at `(func index, param index)` of the enclosing function.
    Param(usize, usize),
    /// Local variable binding event.
    Binding(BindingEvent),
    /// The enclosing method's receiver: a value, never a handler reference.
    Receiver,
}

#[derive(Debug, Clone)]
pub(super) struct CallSite {
    pub(super) file: usize,
    pub(super) args: Vec<(usize, usize)>,
}

/// Substitution frame for evaluating a wrapper's return expression in the
/// context of one call site: parameters of `(file, func_index)` map to the
/// argument expressions passed by `caller_file`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct ParamFrame {
    file: usize,
    func_index: usize,
    caller_file: usize,
    args: Vec<(usize, usize)>,
}

/// Parsed call expression `callee(args...)` covering a whole handler
/// expression; argument offsets are relative to the expression text.
pub(super) struct HandlerCall {
    pub(super) callee_end: usize,
    pub(super) args: Vec<(usize, usize)>,
}

pub(super) fn parse_handler_call(text: &str) -> Option<HandlerCall> {
    let bytes = text.as_bytes();
    let (_, first_end) = ident_at(text, 0)?;
    let mut cursor = first_end;
    loop {
        let after = skip_ws(text, cursor);
        if bytes.get(after) != Some(&b'.') {
            break;
        }
        let segment_start = skip_ws(text, after + 1);
        let (_, segment_end) = ident_at(text, segment_start)?;
        cursor = segment_end;
    }
    let callee_end = cursor;
    let open = skip_ws(text, cursor);
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let close = matching_delim(text, open, b'(', b')')?;
    if skip_ws(text, close + 1) != text.len() {
        return None;
    }
    Some(HandlerCall {
        callee_end,
        args: split_top_level(text, open + 1, close),
    })
}

pub(super) struct HandlerResolver<'a> {
    pub(super) files: &'a [ParsedFile],
    pub(super) module_path: Option<&'a str>,
    pub(super) index: &'a HashMap<String, Vec<(usize, usize)>>,
    pub(super) calls: &'a [Vec<GoCall>],
    pub(super) visiting: HashSet<TraceKey>,
    pub(super) steps: usize,
    pub(super) param_subst: Vec<ParamFrame>,
    pub(super) wrapper_closures: Vec<FuncDecl>,
}

impl HandlerResolver<'_> {
    pub(super) fn trace(
        &mut self,
        file_index: usize,
        start: usize,
        end: usize,
        depth: usize,
    ) -> HandlerTrace {
        if depth > MAX_HANDLER_TRACE_DEPTH || self.steps >= MAX_HANDLER_TRACE_STEPS {
            return HandlerTrace::Unresolved;
        }
        self.steps += 1;
        let (start, end) = {
            let masked = self.files[file_index].masked();
            trim_range(masked, start, end)
        };
        if start >= end {
            return HandlerTrace::Unresolved;
        }
        let key = TraceKey::Expr(file_index, start, end, self.param_subst.clone());
        if !self.visiting.insert(key.clone()) {
            return HandlerTrace::Unresolved;
        }
        let outcome = self.trace_expr(file_index, start, end, depth);
        self.visiting.remove(&key);
        outcome
    }

    fn trace_expr(
        &mut self,
        file_index: usize,
        start: usize,
        end: usize,
        depth: usize,
    ) -> HandlerTrace {
        let text = self.files[file_index].masked()[start..end]
            .trim()
            .to_owned();
        if text.is_empty() {
            return HandlerTrace::Unresolved;
        }
        if text.starts_with("func") && word_boundary(&text, 0, "func") {
            let closure = self.files[file_index]
                .funcs
                .iter()
                .find(|func| func.start == start && func.name.is_none())
                .cloned();
            return HandlerTrace::Closure(closure);
        }
        if let Some(call) = parse_handler_call(&text) {
            let callee = &text[..call.callee_end];
            let args: Vec<(usize, usize)> = call
                .args
                .iter()
                .map(|(arg_start, arg_end)| (start + arg_start, start + arg_end))
                .collect();
            return self.trace_call(file_index, start, callee, &args, depth);
        }
        if let Some((name, name_start)) = trailing_ident(&text) {
            if name_start > 0 {
                return self.trace_callee(file_index, &text, start, depth);
            }
            let is_ident = ident_at(&text, 0)
                .is_some_and(|(ident, end)| ident == name.as_str() && end == text.len());
            if !is_ident {
                return HandlerTrace::Unresolved;
            }
            if let Some(local) = self.find_local(file_index, &name, start) {
                return match local {
                    LocalRef::Param(func_index, param_index) => {
                        if let Some((caller_file, arg_start, arg_end)) =
                            self.substituted_arg(file_index, func_index, param_index)
                        {
                            self.trace(caller_file, arg_start, arg_end, depth + 1)
                        } else {
                            self.trace_param(file_index, func_index, param_index, depth)
                        }
                    }
                    LocalRef::Binding(event) => self.trace_binding(file_index, &event, depth),
                    LocalRef::Receiver => HandlerTrace::Unresolved,
                };
            }
            return self.lookup_free_func(file_index, &name).map_or(
                HandlerTrace::Unresolved,
                |(file, func)| {
                    if self.files[file].funcs[func].generic {
                        HandlerTrace::Unresolved
                    } else {
                        HandlerTrace::Decl(file, func)
                    }
                },
            );
        }
        HandlerTrace::Unresolved
    }

    fn trace_call(
        &mut self,
        file_index: usize,
        expr_start: usize,
        callee: &str,
        args: &[(usize, usize)],
        depth: usize,
    ) -> HandlerTrace {
        self.trace_call_value(file_index, expr_start, callee, args, depth, 0)
    }

    /// Trace the handler value produced by `callee(args...)`.
    ///
    /// - Explicit handler arguments (converter calls, func literals, function
    ///   or method references) are resolved directly for stdlib converters
    ///   such as `http.HandlerFunc(h)`.
    /// - For a local wrapper taking handler arguments, the wrapper's return
    ///   expression decides which argument (or which handler) is returned; if
    ///   that does not resolve to a unique handler, fail closed instead of
    ///   picking the first argument.
    /// - With no handler-shaped arguments, a callee is cited only when it has
    ///   the standard handler signature; otherwise handler-typed local/param
    ///   arguments are traced, then the callee's return value (factory), and
    ///   finally the expression fails closed.
    pub(super) fn trace_call_value(
        &mut self,
        file_index: usize,
        call_offset: usize,
        callee: &str,
        args: &[(usize, usize)],
        depth: usize,
        value_index: usize,
    ) -> HandlerTrace {
        let mut candidates = self.explicit_handler_args(file_index, args, depth);
        let callee_decl = self.resolve_callee_decl(file_index, callee, call_offset, depth + 1);
        let callee_func = callee_decl.map(|(file, index)| {
            let func = self.files[file].funcs[index].clone();
            (file, index, func)
        });
        if let Some((_, _, func)) = &callee_func
            && func.generic
        {
            return HandlerTrace::Unresolved;
        }
        if let Some((decl_file, _, func)) = &callee_func {
            if !looks_like_handler(self.files, *decl_file, func) {
                for index in self.handler_typed_arg_indices(file_index, args, Some(func), depth) {
                    if !candidates.contains(&index) {
                        candidates.push(index);
                    }
                }
            }
        } else {
            for index in self.handler_typed_arg_indices(file_index, args, None, depth) {
                if !candidates.contains(&index) {
                    candidates.push(index);
                }
            }
        }
        candidates.sort_unstable();
        if !candidates.is_empty() {
            if let Some((decl_file, decl_index, _)) = callee_func {
                // A local wrapper/adaptor: follow its return value to the
                // argument (or handler) it actually returns, substituting this
                // call's arguments for the wrapper's parameters. Fail closed
                // when that is ambiguous or unresolvable.
                let outcome = self.trace_return_value_for_call(
                    decl_file,
                    decl_index,
                    file_index,
                    args,
                    value_index,
                    depth + 1,
                );
                return match outcome {
                    HandlerTrace::Closure(Some(closure)) => self.trace_wrapper_closure(
                        file_index,
                        decl_index,
                        args,
                        &candidates,
                        closure,
                        depth,
                    ),
                    HandlerTrace::Closure(None) => HandlerTrace::Unresolved,
                    other => other,
                };
            }
            if candidates.len() == 1 {
                let (arg_start, arg_end) = args[candidates[0]];
                return self.trace(file_index, arg_start, arg_end, depth + 1);
            }
            return HandlerTrace::Unresolved;
        }
        if let Some((decl_file, decl_index, func)) = callee_func {
            if looks_like_handler(self.files, decl_file, &func) {
                return HandlerTrace::Decl(decl_file, decl_index);
            }
            let outcome = self.trace_return_value_for_call(
                decl_file,
                decl_index,
                file_index,
                args,
                value_index,
                depth + 1,
            );
            if !matches!(outcome, HandlerTrace::Unresolved) {
                return outcome;
            }
        }
        HandlerTrace::Unresolved
    }

    fn substituted_arg(
        &self,
        file_index: usize,
        func_index: usize,
        param_index: usize,
    ) -> Option<(usize, usize, usize)> {
        for frame in self.param_subst.iter().rev() {
            if frame.file == file_index && frame.func_index == func_index {
                let &(arg_start, arg_end) = frame.args.get(param_index)?;
                return Some((frame.caller_file, arg_start, arg_end));
            }
        }
        None
    }

    fn trace_return_value_for_call(
        &mut self,
        callee_file: usize,
        callee_index: usize,
        caller_file: usize,
        args: &[(usize, usize)],
        value_index: usize,
        depth: usize,
    ) -> HandlerTrace {
        self.param_subst.push(ParamFrame {
            file: callee_file,
            func_index: callee_index,
            caller_file,
            args: args.to_vec(),
        });
        let outcome = self.trace_return_value(callee_file, callee_index, value_index, depth);
        self.param_subst.pop();
        outcome
    }

    /// A wrapper that returns a closure (`return http.HandlerFunc(func(...) {
    /// next.ServeHTTP(...) })`) delegates to one of its captured handler
    /// arguments. Trace that argument instead of analyzing only the wrapper
    /// closure body (which has no direct decode/encode calls). Ambiguous or
    /// unrecognized closures fail closed.
    fn trace_wrapper_closure(
        &mut self,
        caller_file: usize,
        wrapper_index: usize,
        args: &[(usize, usize)],
        candidates: &[usize],
        closure: FuncDecl,
        depth: usize,
    ) -> HandlerTrace {
        let wrapper_file = closure.file;
        let (Some(open), Some(close)) = (closure.body_open, closure.body_close) else {
            return HandlerTrace::Unresolved;
        };
        let masked = self.files[wrapper_file].masked();
        let bytes = masked.as_bytes();
        let end = close.min(bytes.len());
        let mut referenced: Vec<usize> = Vec::new();
        let mut i = open.saturating_add(1);
        while i < end {
            if !is_go_ident_start(bytes[i]) {
                i += 1;
                continue;
            }
            let Some((ident, ident_end)) = ident_at(masked, i) else {
                i += 1;
                continue;
            };
            let mut prev = i;
            while prev > open && bytes[prev - 1].is_ascii_whitespace() {
                prev -= 1;
            }
            if prev > open && bytes[prev - 1] == b'.' {
                i = ident_end;
                continue;
            }
            let after_ident = skip_ws(masked, ident_end);
            if bytes.get(after_ident) == Some(&b':') && bytes.get(after_ident + 1) != Some(&b'=') {
                // A composite-literal field key (`Key{next: 1}`) names a field,
                // not a use of the captured handler parameter.
                i = ident_end;
                continue;
            }
            if let Some(LocalRef::Param(func_index, param_index)) =
                self.find_local(wrapper_file, ident, i)
                && func_index == wrapper_index
                && candidates.contains(&param_index)
                && !referenced.contains(&param_index)
            {
                referenced.push(param_index);
            }
            i = ident_end;
        }
        if referenced.len() == 1 {
            let index = referenced[0];
            if let Some(&(arg_start, arg_end)) = args.get(index) {
                let outcome = self.trace(caller_file, arg_start, arg_end, depth + 1);
                if !matches!(&outcome, HandlerTrace::Unresolved)
                    && !self.wrapper_closures.iter().any(|existing| {
                        existing.file == closure.file && existing.start == closure.start
                    })
                {
                    self.wrapper_closures.push(closure);
                }
                return outcome;
            }
        }
        HandlerTrace::Unresolved
    }

    fn trace_callee(
        &mut self,
        file_index: usize,
        callee: &str,
        offset: usize,
        depth: usize,
    ) -> HandlerTrace {
        self.resolve_callee_decl(file_index, callee, offset, depth)
            .map_or(HandlerTrace::Unresolved, |(file, func)| {
                if self.files[file].funcs[func].generic {
                    HandlerTrace::Unresolved
                } else {
                    HandlerTrace::Decl(file, func)
                }
            })
    }

    pub(super) fn resolve_callee_decl(
        &self,
        file_index: usize,
        callee: &str,
        offset: usize,
        depth: usize,
    ) -> Option<(usize, usize)> {
        let callee = callee.trim();
        let (name, name_start) = trailing_ident(callee)?;
        if name_start > 0 {
            let head = callee[..name_start].trim().trim_end_matches('.').trim();
            let (receiver, _) = trailing_ident(head)?;
            if head != receiver {
                return None;
            }
            if self.files[file_index].imports.contains_key(&receiver) {
                return resolve_imported_func(
                    self.files,
                    self.module_path,
                    file_index,
                    &receiver,
                    &name,
                );
            }
            let type_name = self.infer_var_type(file_index, &receiver, offset, depth + 1)?;
            return self.lookup_method(file_index, &type_name, &name);
        }
        self.lookup_free_func(file_index, &name)
    }

    /// Arguments of a wrapper call that are themselves explicit handler
    /// values: `http.HandlerFunc(h)`, a func literal, or a function/method
    /// reference. Local variables are not treated as explicit handler
    /// arguments (they may be plain parameters of a handler factory).
    fn explicit_handler_args(
        &self,
        file_index: usize,
        args: &[(usize, usize)],
        depth: usize,
    ) -> Vec<usize> {
        let mut found = Vec::new();
        for (index, &(arg_start, arg_end)) in args.iter().enumerate() {
            let text = {
                let masked = self.files[file_index].masked();
                let (start, end) = trim_range(masked, arg_start, arg_end);
                masked[start..end].trim().to_owned()
            };
            if text.is_empty() {
                continue;
            }
            if text.starts_with("func") && word_boundary(&text, 0, "func") {
                found.push(index);
                continue;
            }
            if let Some(call) = parse_handler_call(&text) {
                let callee = &text[..call.callee_end];
                if let Some((name, name_start)) = trailing_ident(callee)
                    && name_start > 0
                {
                    let head = callee[..name_start].trim().trim_end_matches('.').trim();
                    if let Some((head, _)) = trailing_ident(head)
                        && self.files[file_index].imports.contains_key(&head)
                        && matches!(name.as_str(), "HandlerFunc" | "Handler")
                    {
                        found.push(index);
                    }
                }
                continue;
            }
            if let Some((name, name_start)) = trailing_ident(&text) {
                if name_start == 0 {
                    let is_ident = ident_at(&text, 0)
                        .is_some_and(|(ident, end)| ident == name.as_str() && end == text.len());
                    if is_ident
                        && self.find_local(file_index, &name, arg_start).is_none()
                        && self
                            .lookup_free_func(file_index, &name)
                            .is_some_and(|(file, func)| {
                                looks_like_handler(self.files, file, &self.files[file].funcs[func])
                            })
                    {
                        found.push(index);
                    }
                } else {
                    let head = text[..name_start].trim().trim_end_matches('.').trim();
                    if let Some((receiver, _)) = trailing_ident(head)
                        && head == receiver
                        && !self.files[file_index].imports.contains_key(&receiver)
                        && self
                            .infer_var_type(file_index, &receiver, arg_start, depth)
                            .and_then(|ty| self.lookup_method(file_index, &ty, &name))
                            .is_some_and(|(file, func)| {
                                looks_like_handler(self.files, file, &self.files[file].funcs[func])
                            })
                    {
                        found.push(index);
                    }
                }
            }
        }
        found
    }

    /// Argument indices whose value is handler-shaped, using the callee's
    /// parameter types when known and otherwise inspecting local/parameter
    /// types. Locals and parameters are deliberately excluded from
    /// [`Self::explicit_handler_args`] (they may be plain factory arguments),
    /// so wrappers such as `middleware(localHandler)` need this pass.
    fn handler_typed_arg_indices(
        &self,
        file_index: usize,
        args: &[(usize, usize)],
        callee: Option<&FuncDecl>,
        depth: usize,
    ) -> Vec<usize> {
        let mut found = Vec::new();
        for (index, &(arg_start, arg_end)) in args.iter().enumerate() {
            let param = callee.and_then(|func| func.params.get(index));
            let is_handler = match param {
                Some(param) => is_handler_type_text(&param.type_text),
                None => self.arg_is_handler_typed(file_index, arg_start, arg_end, depth),
            };
            if is_handler {
                found.push(index);
            }
        }
        found
    }

    fn arg_is_handler_typed(
        &self,
        file_index: usize,
        arg_start: usize,
        arg_end: usize,
        depth: usize,
    ) -> bool {
        let masked = self.files[file_index].masked();
        let (start, end) = trim_range(masked, arg_start, arg_end);
        let text = masked[start..end].trim();
        let Some((name, name_end)) = ident_at(text, 0) else {
            return false;
        };
        if name_end != text.len() {
            return false;
        }
        match self.find_local(file_index, name, start) {
            Some(LocalRef::Param(func_index, param_index)) => self.files[file_index]
                .funcs
                .get(func_index)
                .and_then(|func| func.params.get(param_index))
                .is_some_and(|param| is_handler_type_text(&param.type_text)),
            Some(LocalRef::Binding(_)) => self
                .infer_var_type(file_index, name, start, depth + 1)
                .is_some_and(|type_name| is_handler_type_text(&type_name)),
            Some(LocalRef::Receiver) | None => false,
        }
    }
}
