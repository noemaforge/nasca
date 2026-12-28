//! Parsed file model, file scanning, and import extraction.

use super::*;

// ---------------------------------------------------------------------------
// Parsed file model
// ---------------------------------------------------------------------------

/// A resolved or unresolved path prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PrefixValue {
    Static(String),
    Dynamic,
}

impl PrefixValue {
    pub(super) fn known(&self) -> &str {
        match self {
            Self::Static(prefix) => prefix,
            Self::Dynamic => "",
        }
    }

    pub(super) fn is_static(&self) -> bool {
        matches!(self, Self::Static(_))
    }
}

/// What a `FastAPI(...)` / `APIRouter(...)` assignment declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RouterKind {
    App,
    Router,
}

#[derive(Debug, Clone)]
pub(super) struct RouterDecl {
    pub(super) name: String,
    pub(super) kind: RouterKind,
    pub(super) prefix_expr: Option<String>,
    pub(super) prefix: PrefixValue,
    pub(super) dependencies: Vec<String>,
    /// `title=` expression (`FastAPI(title=...)`), resolved after the
    /// tree-wide constant index exists.
    pub(super) title_expr: Option<String>,
    /// Resolved `title=` value, when statically known.
    pub(super) title: Option<String>,
    /// `version=` expression (`FastAPI(version=__version__)`).
    pub(super) version_expr: Option<String>,
    /// Resolved `version=` value, when statically known.
    pub(super) version: Option<String>,
    /// `include_in_schema=` on the router constructor (`None` when absent or
    /// not statically known).
    pub(super) include_in_schema: Option<bool>,
}

#[derive(Debug, Clone)]
pub(super) struct IncludeCall {
    pub(super) owner: String,
    pub(super) target: String,
    pub(super) prefix_expr: Option<String>,
    pub(super) prefix: PrefixValue,
    pub(super) dependencies: Vec<String>,
    /// `include_in_schema=` on the `include_router` call (`None` when absent
    /// or not statically known). Inherited by every route below the mount.
    pub(super) include_in_schema: Option<bool>,
}

/// One `<owner>.add_api_route(...)` registration.
///
/// Only hidden registrations are reported (as [`REASON_HIDDEN_FROM_SCHEMA`]
/// exclusions): `include_in_schema=False` on the call, on the owner router, or
/// on an `include_router` along the mount path. Visible `add_api_route` calls
/// are not part of the supported discovery surface and produce no task.
#[derive(Debug, Clone)]
pub(super) struct ApiRouteCall {
    pub(super) owner: String,
    pub(super) path: PathArg,
    pub(super) methods: Vec<Method>,
    pub(super) include_in_schema: Option<bool>,
}

/// One static or dynamic route path from a decorator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PathArg {
    Static {
        value: String,
        line: usize,
    },
    /// Not statically known at parse time. `expr` is kept so the expression can
    /// be re-evaluated once the tree-wide constant index exists (an f-string
    /// such as `f"{API_PREFIX}/health"` is resolvable even though it is not a
    /// plain literal).
    Dynamic {
        line: usize,
        expr: String,
    },
    Missing {
        line: usize,
    },
}

impl PathArg {
    pub(super) fn line(&self) -> usize {
        match self {
            Self::Static { line, .. } | Self::Dynamic { line, .. } | Self::Missing { line } => {
                *line
            }
        }
    }
}

/// One route decorator, already expanded per HTTP method.
#[derive(Debug, Clone)]
pub(super) struct DecoratorRoute {
    pub(super) method: Method,
    pub(super) decorator_start: usize,
    pub(super) decorator_end: usize,
    pub(super) owner: String,
    pub(super) path: PathArg,
    pub(super) response_models: Vec<String>,
    pub(super) response_schema_refs: Vec<String>,
    pub(super) dependencies: Vec<String>,
    pub(super) name: Option<String>,
    /// `include_in_schema=` on the decorator (`None` when absent or not
    /// statically known). `Some(false)` hides the operation from the schema.
    pub(super) include_in_schema: Option<bool>,
}

/// One handler parameter with its annotation and default text.
#[derive(Debug, Clone)]
pub(super) struct ParamInfo {
    pub(super) name: String,
    pub(super) annotation: Option<String>,
    pub(super) default: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct HandlerInfo {
    pub(super) name: String,
    pub(super) def_line: usize,
    pub(super) sig_end_line: usize,
    pub(super) params: Vec<ParamInfo>,
    pub(super) return_refs: Vec<String>,
    pub(super) has_annotation: bool,
}

#[derive(Debug, Clone)]
pub(super) struct RouteDecl {
    pub(super) route: DecoratorRoute,
    pub(super) handler: HandlerInfo,
}

#[derive(Debug, Clone)]
pub(super) enum ImportKind {
    Module {
        module: String,
        alias: Option<String>,
    },
    From {
        module: String,
        level: usize,
        names: Vec<(String, Option<String>)>,
    },
}

#[derive(Debug, Clone)]
pub(super) struct ImportDecl {
    pub(super) kind: ImportKind,
}

pub(super) struct ParsedFile {
    pub(super) rel: String,
    pub(super) module: String,
    pub(super) is_package: bool,
    pub(super) lines: Vec<String>,
    pub(super) masked: Vec<MaskedLine>,
    pub(super) imports: Vec<ImportDecl>,
    pub(super) routers: Vec<RouterDecl>,
    pub(super) includes: Vec<IncludeCall>,
    pub(super) api_route_calls: Vec<ApiRouteCall>,
    pub(super) routes: Vec<RouteDecl>,
    pub(super) route_exclusions: Vec<AdapterExclusion>,
    pub(super) schemas: Vec<SchemaClassDecl>,
    /// Module-level `Name = Annotated[...]` aliases, expanded in handler
    /// annotations (bounded, cycle-safe).
    pub(super) aliases: HashMap<String, String>,
    /// Variables bound to an auth scheme constructor (`security =
    /// HTTPBearer()`), recognized as auth guards when used in `Depends(...)`.
    pub(super) auth_names: HashSet<String>,
    /// `name = callee(...)` call bindings that are not router declarations
    /// (`app = create_app()`), followed to the router a factory returns.
    /// `None` when one name is bound to different callees.
    pub(super) factory_bindings: HashMap<String, Option<String>>,
    /// Dotted expressions returned by each function (nested functions
    /// excluded).
    pub(super) function_returns: HashMap<String, Vec<String>>,
}

// ---------------------------------------------------------------------------
// File parsing
// ---------------------------------------------------------------------------

pub(super) const HTTP_METHOD_NAMES: &[(&str, Method)] = &[
    ("get", Method::Get),
    ("post", Method::Post),
    ("put", Method::Put),
    ("patch", Method::Patch),
    ("delete", Method::Delete),
    ("head", Method::Head),
    ("options", Method::Options),
];

pub(super) fn method_for_decorator(name: &str) -> Option<Method> {
    HTTP_METHOD_NAMES
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, method)| *method)
}

pub(super) fn parse_file(rel: &str, source: &str) -> ParsedFile {
    let lines: Vec<String> = source.lines().map(str::to_owned).collect();
    let masked = mask_source(source);
    let is_package = rel.ends_with("/__init__.py") || rel == "__init__.py";
    let module = module_name_for(rel);
    let imports = scan_imports(&masked);
    let routers = scan_routers(&masked, &lines);
    let includes = scan_includes(&masked, &lines);
    let api_route_calls = scan_api_route_calls(&masked, &lines);
    let (routes, route_exclusions) = scan_route_decorators(&masked, &lines);
    let aliases = scan_annotation_aliases(&masked, &lines);
    let auth_names = scan_auth_names(&masked, &lines);
    let factory_bindings = scan_factory_bindings(&masked, &lines);
    let function_returns = scan_function_returns(&masked, &lines);
    let mut parsed = ParsedFile {
        rel: rel.to_owned(),
        module,
        is_package,
        lines,
        masked,
        imports,
        routers,
        includes,
        api_route_calls,
        routes,
        route_exclusions,
        schemas: Vec::new(),
        aliases,
        auth_names,
        factory_bindings,
        function_returns,
    };
    parsed.schemas = scan_schemas_in_file(&parsed);
    parsed
}

/// Module-level `Name = Annotated[...]` / `Name: TypeAlias = Annotated[...]`
/// aliases used to expand handler annotations.
pub(super) fn scan_annotation_aliases(
    masked: &[MaskedLine],
    lines: &[String],
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut i = 0usize;
    while i < masked.len() {
        if !masked[i].statement {
            i += 1;
            continue;
        }
        let trimmed = masked[i].text.trim_start();
        if trimmed.starts_with('@')
            || keyword_rest(trimmed, "def").is_some()
            || keyword_rest(trimmed, "async").is_some()
            || keyword_rest(trimmed, "class").is_some()
            || keyword_rest(trimmed, "if").is_some()
        {
            i += 1;
            continue;
        }
        let end = logical_statement_end(masked, i);
        let joined_masked = masked[i..=end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let joined_orig = lines[i..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        if let Some(eq) = find_assignment_eq(&joined_masked, 0) {
            let left = joined_masked[..eq].trim();
            let name = left
                .split(':')
                .next()
                .unwrap_or(left)
                .trim()
                .rsplit('.')
                .next()
                .unwrap_or("")
                .trim();
            let value = clean_orig[eq + 1..].trim();
            if is_simple_py_identifier(name) && value.starts_with("Annotated[") {
                out.entry(name.to_owned())
                    .or_insert_with(|| value.to_owned());
            }
        }
        i = end + 1;
    }
    out
}

/// Variables assigned an auth scheme constructor (`security = HTTPBearer()`),
/// so `Depends(security)` is recognized as an auth guard.
pub(super) fn scan_auth_names(masked: &[MaskedLine], lines: &[String]) -> HashSet<String> {
    let mut out = HashSet::new();
    for (line_idx, line) in masked.iter().enumerate() {
        if !line.statement {
            continue;
        }
        let text = &line.text;
        let Some(eq) = find_assignment_eq(text, 0) else {
            continue;
        };
        let left = text[..eq].trim();
        let name = left
            .split(':')
            .next()
            .unwrap_or(left)
            .trim()
            .rsplit('.')
            .next()
            .unwrap_or("")
            .trim();
        if !is_simple_py_identifier(name) {
            continue;
        }
        let end = logical_statement_end(masked, line_idx);
        let joined_orig = lines[line_idx..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        let rhs = clean_orig[eq + 1..].trim();
        if !extract_security_schemes(rhs).is_empty() {
            out.insert(name.to_owned());
        }
    }
    out
}

/// Simple call bindings (`name = callee(...)`), used to follow `app =
/// create_app()` to the router a factory returns.
pub(super) fn scan_factory_bindings(
    masked: &[MaskedLine],
    lines: &[String],
) -> HashMap<String, Option<String>> {
    let mut out: HashMap<String, Option<String>> = HashMap::new();
    let mut i = 0usize;
    while i < masked.len() {
        if !masked[i].statement {
            i += 1;
            continue;
        }
        let trimmed = masked[i].text.trim_start();
        if trimmed.starts_with('@') {
            i += 1;
            continue;
        }
        let end = logical_statement_end(masked, i);
        let joined_masked = masked[i..=end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let joined_orig = lines[i..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        let Some(eq) = find_assignment_eq(&joined_masked, 0) else {
            i = end + 1;
            continue;
        };
        let left = joined_masked[..eq].trim();
        let name = left
            .split(':')
            .next()
            .unwrap_or(left)
            .trim()
            .rsplit('.')
            .next()
            .unwrap_or("")
            .trim();
        if !is_simple_py_identifier(name) {
            i = end + 1;
            continue;
        }
        let rhs = clean_orig[eq + 1..].trim();
        let Some((callee, _args)) = parse_python_call(rhs) else {
            i = end + 1;
            continue;
        };
        // Router declarations are handled by `scan_routers`.
        if matches!(last_dotted_component(callee), "FastAPI" | "APIRouter") {
            i = end + 1;
            continue;
        }
        let callee = callee.to_owned();
        match out.get(name) {
            None => {
                out.insert(name.to_owned(), Some(callee));
            }
            Some(Some(existing)) if *existing == callee => {}
            Some(_) => {
                // Rebound to a different callee: not statically resolvable.
                out.insert(name.to_owned(), None);
            }
        }
        i = end + 1;
    }
    out
}

/// Dotted expressions returned by each function, keyed by function name.
///
/// Returns inside nested `def` bodies belong to the nested function and are
/// skipped. Only simple dotted identifiers are recorded: a factory returning a
/// router (`return app`) is the pattern this feeds.
pub(super) fn scan_function_returns(
    masked: &[MaskedLine],
    lines: &[String],
) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for (line_idx, line) in masked.iter().enumerate() {
        if !line.statement {
            continue;
        }
        let Some((name, def_indent)) = function_header(line.text.trim_start(), line.indent) else {
            continue;
        };
        let mut nested_indent: Option<usize> = None;
        let mut i = line_idx + 1;
        while i < masked.len() {
            let candidate = &masked[i];
            if candidate.statement {
                if candidate.indent <= def_indent {
                    break;
                }
                if let Some(nested) = nested_indent {
                    if candidate.indent <= nested {
                        nested_indent = None;
                    } else {
                        i += 1;
                        continue;
                    }
                }
                let text = candidate.text.trim_start();
                if function_header(text, candidate.indent).is_some() {
                    nested_indent = Some(candidate.indent);
                    i += 1;
                    continue;
                }
                if keyword_rest(text, "return").is_some() {
                    let end = logical_statement_end(masked, i);
                    let joined_orig = lines[i..=end].join("\n");
                    let clean = strip_py_comments_preserve_len(&joined_orig);
                    let expr = clean
                        .trim_start()
                        .strip_prefix("return")
                        .unwrap_or("")
                        .trim();
                    let expr = strip_outer_parens(expr);
                    if is_dotted_identifier(expr) {
                        let entries = out.entry(name.clone()).or_default();
                        if !entries.iter().any(|existing| existing == expr) {
                            entries.push(expr.to_owned());
                        }
                    }
                    i = end + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    out
}

/// `(function name, indent)` when `trimmed` starts a `def` / `async def`.
pub(super) fn function_header(trimmed: &str, indent: usize) -> Option<(String, usize)> {
    let rest = if let Some(rest) = keyword_rest(trimmed, "def") {
        rest
    } else {
        let rest = keyword_rest(trimmed, "async")?;
        keyword_rest(rest.trim_start(), "def")?
    };
    let name = leading_ident(rest.trim_start());
    (!name.is_empty()).then(|| (name.to_owned(), indent))
}

/// Annotation aliases indexed across files: a name defined to the same
/// `Annotated[...]` text everywhere resolves globally, a name with conflicting
/// definitions only resolves in its own file.
pub(super) struct AliasIndex {
    pub(super) global: HashMap<String, Option<String>>,
}

impl AliasIndex {
    pub(super) fn new(files: &[ParsedFile]) -> Self {
        let mut global: HashMap<String, Option<String>> = HashMap::new();
        for file in files {
            for (name, value) in &file.aliases {
                match global.get(name) {
                    None => {
                        global.insert(name.clone(), Some(value.clone()));
                    }
                    Some(Some(existing)) if existing == value => {}
                    Some(_) => {
                        global.insert(name.clone(), None);
                    }
                }
            }
        }
        Self { global }
    }

    /// Expand a simple annotation alias to its `Annotated[...]` text, bounded
    /// and cycle-safe: the file's own aliases win, then a unique global one.
    pub(super) fn expand(
        &self,
        file_aliases: &HashMap<String, String>,
        annotation: &str,
    ) -> String {
        let mut current = annotation.trim();
        for _ in 0..4 {
            if !is_simple_py_identifier(current) {
                break;
            }
            if let Some(next) = file_aliases.get(current) {
                current = next.trim();
                continue;
            }
            match self.global.get(current) {
                Some(Some(next)) => current = next.trim(),
                _ => break,
            }
        }
        current.to_owned()
    }
}

/// Dotted module path of a repo-relative Python file (`app/api/main.py` ->
/// `app.api.main`, `app/api/__init__.py` -> `app.api`).
pub(super) fn module_name_for(rel: &str) -> String {
    let mut parts: Vec<&str> = rel.split('/').collect();
    let file = parts.pop().unwrap_or("");
    let stem = file.strip_suffix(".py").unwrap_or(file);
    if stem != "__init__" {
        parts.push(stem);
    }
    parts.join(".")
}

// ---------------------------------------------------------------------------
// Imports
// ---------------------------------------------------------------------------

pub(super) fn scan_imports(masked: &[MaskedLine]) -> Vec<ImportDecl> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < masked.len() {
        if !masked[i].statement {
            i += 1;
            continue;
        }
        let trimmed = masked[i].text.trim_start();
        if keyword_rest(trimmed, "import").is_none() && keyword_rest(trimmed, "from").is_none() {
            i += 1;
            continue;
        }
        let end = logical_statement_end(masked, i);
        let joined = masked[i..=end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let joined = strip_py_comments_preserve_len(&joined);
        if let Some(rest) = keyword_rest(joined.trim_start(), "import") {
            for part in rest.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let (module, alias) = match part.split_once(" as ") {
                    Some((module, alias)) => (module.trim(), Some(alias.trim().to_owned())),
                    None => (part, None),
                };
                if module.is_empty() {
                    continue;
                }
                out.push(ImportDecl {
                    kind: ImportKind::Module {
                        module: module.to_owned(),
                        alias,
                    },
                });
            }
        } else if let Some(rest) = keyword_rest(joined.trim_start(), "from") {
            let rest = rest.trim_start();
            let level = rest.bytes().take_while(|byte| *byte == b'.').count();
            let rest = rest[level..].trim_start();
            let Some((module, names_text)) = rest.split_once(" import ") else {
                i = end + 1;
                continue;
            };
            let module = module.trim().to_owned();
            let names_text = names_text.trim();
            let names_text = strip_outer_parens(names_text);
            let mut names = Vec::new();
            for entry in names_text.split(',') {
                let entry = entry.trim();
                if entry.is_empty() {
                    continue;
                }
                let (name, alias) = match entry.split_once(" as ") {
                    Some((name, alias)) => (name.trim(), Some(alias.trim().to_owned())),
                    None => (entry, None),
                };
                if name.is_empty() {
                    continue;
                }
                names.push((name.to_owned(), alias));
            }
            out.push(ImportDecl {
                kind: ImportKind::From {
                    module,
                    level,
                    names,
                },
            });
        }
        i = end + 1;
    }
    out
}
