//! Constant folding for Go path arguments and registration classification.

use super::*;

// ---------------------------------------------------------------------------
// Path arguments and route registration classification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum StaticArg {
    Static(String),
    Dynamic,
    Invalid,
    Missing,
}

/// Bounded, cycle-safe folding of Go string constant expressions.
///
/// Resolves string literals, package-level `const`/`var` bindings (same file,
/// then same package), local bindings in scope, `pkg.Name` through an import
/// alias, and `+` concatenation. Anything else is unresolvable and is
/// reported by the caller as a `dynamic_url` exclusion rather than dropped.
pub(super) struct ConstResolver<'a> {
    pub(super) files: &'a [ParsedFile],
    pub(super) module_path: Option<&'a str>,
}

const MAX_CONST_DEPTH: usize = 8;

impl<'a> ConstResolver<'a> {
    pub(super) fn new(files: &'a [ParsedFile], module_path: Option<&'a str>) -> Self {
        Self { files, module_path }
    }

    pub(super) fn eval_arg(&self, file: usize, start: usize, end: usize) -> StaticArg {
        let mut visiting = HashSet::new();
        if let Some(value) = self.eval(file, start, end, 0, &mut visiting) {
            return StaticArg::Static(value);
        }
        self.classify_failure(file, start, end)
    }

    /// Keep the historical distinction between a dynamic expression and a
    /// non-string one (a bare number) when folding fails.
    fn classify_failure(&self, file: usize, start: usize, end: usize) -> StaticArg {
        let parsed = &self.files[file];
        let masked = parsed.masked();
        // Trim the source: a masked string literal is all spaces and would be
        // trimmed away, losing the argument.
        let (start, end) = trim_range(&parsed.source, start, end);
        if start >= end {
            return StaticArg::Missing;
        }
        let text = &masked[start..end];
        if text.contains('+')
            || text.contains('(')
            || text.chars().any(|ch| ch.is_ascii_alphabetic())
            || parsed
                .lex
                .strings
                .iter()
                .any(|span| span.start >= start && span.start < end)
        {
            StaticArg::Dynamic
        } else {
            StaticArg::Invalid
        }
    }

    fn eval(
        &self,
        file: usize,
        start: usize,
        end: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        if depth > MAX_CONST_DEPTH {
            return None;
        }
        let parsed = &self.files[file];
        let masked = parsed.masked();
        // Trim against the source (not the masked text): masked string
        // literals are spaces and would be trimmed away entirely.
        let (mut start, mut end) = trim_range(&parsed.source, start, end);
        while start < end
            && masked.as_bytes()[start] == b'('
            && matching_delim(masked, start, b'(', b')') == Some(end - 1)
        {
            let (inner_start, inner_end) = trim_range(&parsed.source, start + 1, end - 1);
            start = inner_start;
            end = inner_end;
        }
        if start >= end {
            return None;
        }
        let parts = split_on_top_level_plus(masked, start, end);
        if parts.len() > 1 {
            let mut value = String::new();
            for (part_start, part_end) in parts {
                value.push_str(&self.eval(file, part_start, part_end, depth + 1, visiting)?);
            }
            return Some(value);
        }
        if let Some((literal, after)) = go_string_at(&parsed.source, start) {
            return (after == end).then(|| literal.to_owned());
        }
        let (first, first_end) = ident_at(masked, start)?;
        let after = skip_ws(masked, first_end);
        if after >= end {
            return self.resolve_ident(file, first, start, depth, visiting);
        }
        if masked.as_bytes().get(after) == Some(&b'.') {
            let (second, second_end) = ident_at(masked, skip_ws(masked, after + 1))?;
            if skip_ws(masked, second_end) < end {
                return None;
            }
            return self.resolve_dotted(file, first, second, start, depth, visiting);
        }
        None
    }

    /// Identifier in scope at `use_offset`: the latest local declaration
    /// shadows package-level names, exactly like Go.
    fn resolve_ident(
        &self,
        file: usize,
        name: &str,
        use_offset: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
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
            // An intervening declaration/assignment of the same name (for
            // example `if cond { p = "/b" }`) may have executed even though
            // its block is closed at the use: the selected value would be
            // stale, so fail closed instead of emitting a wrong route.
            if parsed.bindings.iter().any(|later| {
                later.name == name && event.offset < later.offset && later.offset <= use_offset
            }) {
                return None;
            }
            let (start, end) = event.init?;
            return self.eval_guarded(file, start, end, depth, visiting);
        }
        self.resolve_package_binding(file, name, depth, visiting)
    }

    fn resolve_package_binding(
        &self,
        file: usize,
        name: &str,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        let dir = parent_dir(&self.files[file].rel);
        let package = self.files[file].package.clone();
        let mut candidates = vec![file];
        for (index, other) in self.files.iter().enumerate() {
            if index != file && parent_dir(&other.rel) == dir && other.package == package {
                candidates.push(index);
            }
        }
        let mut found: Option<(usize, usize, usize)> = None;
        for index in candidates {
            let parsed = &self.files[index];
            for binding in parsed.consts.iter().chain(parsed.top_vars.iter()) {
                if binding.name != name {
                    continue;
                }
                // A declaration without an evaluable initializer (or two
                // declarations, e.g. behind different build tags) is
                // ambiguous: fail closed instead of taking the first.
                let (start, end) = binding.init?;
                if found.is_some() {
                    return None;
                }
                found = Some((index, start, end));
            }
        }
        let (index, start, end) = found?;
        self.eval_guarded(index, start, end, depth, visiting)
    }

    /// `pkg.Name` where `pkg` is an import alias of another scanned package.
    fn resolve_dotted(
        &self,
        file: usize,
        first: &str,
        second: &str,
        use_offset: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        // A local binding with the same name shadows the import.
        let use_depth = brace_depth_at(self.files[file].masked(), use_offset);
        if self.files[file].bindings.iter().any(|event| {
            event.name == first
                && event.offset <= use_offset
                && use_offset < event.scope_end
                && event.depth <= use_depth
        }) {
            return None;
        }
        let import_path = self.files[file].imports.get(first)?;
        let dir = dir_for_import_path(self.files, self.module_path, import_path)?;
        let mut found: Option<(usize, usize, usize)> = None;
        for (index, other) in self.files.iter().enumerate() {
            if parent_dir(&other.rel) != dir {
                continue;
            }
            for binding in other.consts.iter().chain(other.top_vars.iter()) {
                if binding.name != second {
                    continue;
                }
                let (start, end) = binding.init?;
                if found.is_some() {
                    return None;
                }
                found = Some((index, start, end));
            }
        }
        let (index, start, end) = found?;
        self.eval_guarded(index, start, end, depth, visiting)
    }

    fn eval_guarded(
        &self,
        file: usize,
        start: usize,
        end: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        if !visiting.insert((file, start)) {
            return None;
        }
        let value = self.eval(file, start, end, depth, visiting);
        visiting.remove(&(file, start));
        value
    }
}

/// Split `[start, end)` on top-level `+` (masked text: strings are blank).
fn split_on_top_level_plus(text: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut item = start;
    let mut i = start;
    while i < end.min(bytes.len()) {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'+' if depth == 0 => {
                ranges.push((item, i));
                item = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((item, end));
    ranges
}

fn go_string_at(source: &str, idx: usize) -> Option<(&str, usize)> {
    use crate::io::go_lex::go_string_literal_at;
    go_string_literal_at(source, idx)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PathArg {
    Static(String),
    Dynamic,
    Unsupported,
    Invalid,
    Missing,
}

#[derive(Debug, Clone)]
pub(super) struct Registration {
    pub(super) methods: Vec<Method>,
    pub(super) path: PathArg,
    pub(super) handler: Option<(usize, usize)>,
    /// Statically evaluated method token that Nasca does not model
    /// (`MethodFunc("LINK", ...)`): reported as `unsupported_method`.
    pub(super) unsupported_method: Option<String>,
}

fn method_from_token(token: &str) -> Option<Method> {
    match token.to_ascii_uppercase().as_str() {
        "GET" => Some(Method::Get),
        "POST" => Some(Method::Post),
        "PUT" => Some(Method::Put),
        "PATCH" => Some(Method::Patch),
        "DELETE" => Some(Method::Delete),
        "HEAD" => Some(Method::Head),
        "OPTIONS" => Some(Method::Options),
        _ => None,
    }
}

fn method_from_callee(callee: &str) -> Option<Method> {
    method_from_token(callee)
}

/// Split a net/http pattern into `(method, path)`; `None` method means every
/// method. A pattern that does not start with `/` after an optional method is
/// a host pattern, reported as unsupported by the caller.
fn split_http_pattern(pattern: &str) -> (Option<Method>, &str) {
    let trimmed = pattern.trim();
    if trimmed.starts_with('/') {
        return (None, trimmed);
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let first = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("").trim();
    match method_from_token(first) {
        Some(method) if rest.starts_with('/') => (Some(method), rest),
        _ => (None, trimmed),
    }
}

pub(super) fn classify_registration(
    files: &[ParsedFile],
    file_index: usize,
    module_path: Option<&str>,
    call: &GoCall,
) -> Option<Registration> {
    let resolver = ConstResolver::new(files, module_path);
    let lower = call.callee.to_ascii_lowercase();
    if let Some(method) = method_from_callee(&call.callee) {
        return Some(Registration {
            methods: vec![method],
            path: call.arg(0).map_or(PathArg::Missing, |(start, end)| {
                path_arg_from_literal(&resolver, file_index, start, end, false)
            }),
            handler: call.arg(1),
            unsupported_method: None,
        });
    }
    match lower.as_str() {
        "handle" | "handlefunc" => {
            let pattern = call.arg(0).map_or(PathArg::Missing, |(start, end)| {
                path_arg_from_literal(&resolver, file_index, start, end, true)
            });
            match &pattern {
                PathArg::Static(raw) => {
                    let (method, path) = split_http_pattern(raw);
                    let methods = vec![method.unwrap_or(Method::Get)];
                    let path = if path.starts_with('/') {
                        PathArg::Static(path.to_owned())
                    } else {
                        PathArg::Unsupported
                    };
                    Some(Registration {
                        methods,
                        path,
                        handler: call.arg(1),
                        unsupported_method: None,
                    })
                }
                other => Some(Registration {
                    methods: vec![
                        call.arg(0)
                            .and_then(|(start, end)| {
                                method_from_partial_pattern(&resolver, file_index, start, end)
                            })
                            .unwrap_or(Method::Get),
                    ],
                    path: other.clone(),
                    handler: call.arg(1),
                    unsupported_method: None,
                }),
            }
        }
        "method" | "methodfunc" => {
            let method_token = call.arg(0).and_then(|(start, end)| {
                match resolver.eval_arg(file_index, start, end) {
                    StaticArg::Static(value) => Some(value),
                    _ => None,
                }
            });
            let method = method_token.as_deref().and_then(method_from_token);
            let path = call.arg(1).map_or(PathArg::Missing, |(start, end)| {
                path_arg_from_literal(&resolver, file_index, start, end, false)
            });
            // An unresolvable or unmodelled method keeps the registration with
            // no method so discovery reports an exclusion instead of dropping it.
            Some(Registration {
                methods: method.into_iter().collect(),
                path,
                handler: call.arg(2),
                unsupported_method: method_token.filter(|token| method_from_token(token).is_none()),
            })
        }
        _ => None,
    }
}

/// Method named by the leading literal chunk of an unresolvable pattern
/// (`"POST "+path`), so a dynamic-url exclusion carries the right method.
fn method_from_partial_pattern(
    resolver: &ConstResolver<'_>,
    file: usize,
    start: usize,
    end: usize,
) -> Option<Method> {
    let parsed = &resolver.files[file];
    let parts = split_on_top_level_plus(parsed.masked(), start, end);
    let (start, end) = parts.first().copied()?;
    let (start, end) = trim_range(&parsed.source, start, end);
    let (literal, after) = go_string_at(&parsed.source, start)?;
    if after != end {
        return None;
    }
    method_from_token(literal.split_whitespace().next()?)
}

fn path_arg_from_literal(
    resolver: &ConstResolver<'_>,
    file: usize,
    start: usize,
    end: usize,
    pattern: bool,
) -> PathArg {
    match resolver.eval_arg(file, start, end) {
        StaticArg::Static(value) => {
            if pattern || value.starts_with('/') {
                PathArg::Static(value)
            } else {
                PathArg::Invalid
            }
        }
        StaticArg::Dynamic => PathArg::Dynamic,
        StaticArg::Invalid => PathArg::Invalid,
        StaticArg::Missing => PathArg::Missing,
    }
}
