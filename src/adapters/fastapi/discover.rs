//! Top-level FastAPI discovery, route emission, handler seeds, and citation anchors.

use super::*;

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

pub(super) fn discover_repo(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> Result<AdapterDiscovery, AdapterError> {
    let (files, mut exclusions) = collect_py_files(repo, includes, options.include_tests)?;
    let mut parsed = Vec::with_capacity(files.len());
    for (rel, path) in files {
        let source = fs::read_to_string(&path)
            .map_err(|err| AdapterError::new(format!("fastapi: failed to read {rel}: {err}")))?;
        parsed.push(parse_file(&rel, &source));
    }

    let consts = ConstIndex::collect(&parsed);
    for file in &mut parsed {
        for router in &mut file.routers {
            if let Some(expr) = &router.prefix_expr {
                router.prefix = consts.resolve_prefix(expr);
            }
            if let Some(expr) = &router.title_expr {
                router.title = resolve_static_string(expr, &consts);
            }
            if let Some(expr) = &router.version_expr {
                router.version = resolve_static_string(expr, &consts);
            }
        }
        for include in &mut file.includes {
            if let Some(expr) = &include.prefix_expr {
                include.prefix = consts.resolve_prefix(expr);
            }
        }
    }
    let (title, version) = declared_app_metadata(&parsed);
    resolve_route_paths(&mut parsed, &consts);
    let modules = ModuleIndex::new(&parsed);
    let aliases = AliasIndex::new(&parsed);
    // Auth-scheme variables are module-scoped but usually defined once in a
    // shared `deps` module and imported everywhere, so the hint recognizes
    // the union of every name bound to a security scheme in the tree.
    let auth_names: HashSet<String> = parsed
        .iter()
        .flat_map(|file| file.auth_names.iter().cloned())
        .collect();

    let schema_classes = scan_schema_classes(&parsed);
    let schema_citations: HashMap<String, Citation> = schema_classes
        .iter()
        .map(|class| (class.name.clone(), class.citation.clone()))
        .collect();
    let known_schemas: HashSet<String> = schema_citations.keys().cloned().collect();
    let mut schemas: Vec<AdapterSchema> = schema_classes
        .into_iter()
        .map(SchemaClassDecl::into_adapter_schema)
        .collect();
    schemas.sort_by(|left, right| left.name.cmp(&right.name));

    let (graph, prefix_exclusions) = build_prefix_graph(&parsed, &modules);
    exclusions.extend(prefix_exclusions);
    let mounts = propagate_mounts(&parsed, &graph);
    // Dependencies declared on an app, a parent router, or an include call
    // apply to every route below them, so the security hint sees the union
    // inherited along the mount graph (bounded fixpoint, cycle-safe).
    let inherited_dependencies = propagate_dependencies(&parsed, &graph);
    let node_index: HashMap<(usize, usize), usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| ((node.file, node.router), idx))
        .collect();

    let mut routes = Vec::new();
    let mut seen_routes: HashSet<RouteKey> = HashSet::new();
    let mut seen_exclusions: HashSet<RouteKey> = HashSet::new();

    for file in &parsed {
        exclusions.extend(file.route_exclusions.iter().cloned());
    }

    // Deterministic file/decorator order is the parse order already.
    for (file_idx, file) in parsed.iter().enumerate() {
        for decl in &file.routes {
            let owner = resolve_router_ref(&parsed, &modules, file_idx, &decl.route.owner);
            let Some(owner) = owner else {
                let path =
                    join_route_paths(UNRESOLVED_ROUTER_PATH, declared_known(&decl.route.path));
                push_exclusion(
                    &mut exclusions,
                    &mut seen_exclusions,
                    decl.route.method,
                    &path,
                    REASON_ROUTER_UNRESOLVED,
                );
                continue;
            };
            let owner_idx = node_index[&(owner.0, owner.1)];
            let owner_router = &parsed[owner.0].routers[owner.1];
            collect_decl_routes(
                &parsed,
                file_idx,
                &mounts[owner_idx],
                owner_router,
                decl,
                &known_schemas,
                &schema_citations,
                &aliases,
                &auth_names,
                &inherited_dependencies[owner_idx],
                &mut routes,
                &mut exclusions,
                &mut seen_routes,
                &mut seen_exclusions,
            );
        }
    }

    // `add_api_route` / `add_route` registrations: only hidden ones surface,
    // as `hidden_from_schema` exclusions.
    for (file_idx, file) in parsed.iter().enumerate() {
        for call in &file.api_route_calls {
            collect_api_route_exclusions(
                &parsed,
                &modules,
                file_idx,
                &mounts,
                &node_index,
                call,
                &mut exclusions,
                &mut seen_exclusions,
            );
        }
    }

    // A discovered route wins over a route exclusion for the same canonical
    // key; test-code source exclusions are path records, not route keys.
    exclusions.retain(|exclusion| {
        exclusion.is_test_code()
            || !seen_routes.contains(&route_key(exclusion.method, &exclusion.path))
    });

    Ok(AdapterDiscovery {
        routes,
        schemas,
        exclusions,
        title,
        version,
    })
}

/// OpenAPI title/version declared by `FastAPI(...)` constructors.
///
/// Only values that are statically known, non-blank, and unambiguous survive:
/// a value is dropped when it is dynamic, blank (`title=""`, `title=None`), or
/// when different app declarations disagree, so the assembled spec never
/// guesses (and a blank seed can never poison persisted metadata, which
/// assemble rejects). Returns `(title, version)`.
pub(super) fn declared_app_metadata(files: &[ParsedFile]) -> (Option<String>, Option<String>) {
    let mut titles = BTreeSet::new();
    let mut versions = BTreeSet::new();
    for file in files {
        for router in &file.routers {
            if router.kind != RouterKind::App {
                continue;
            }
            if let Some(title) = &router.title
                && !title.trim().is_empty()
            {
                titles.insert(title.clone());
            }
            if let Some(version) = &router.version
                && !version.trim().is_empty()
            {
                versions.insert(version.clone());
            }
        }
    }
    let unique = |values: BTreeSet<String>| match values.len() {
        1 => values.into_iter().next(),
        _ => None,
    };
    (unique(titles), unique(versions))
}

/// Resolve a metadata expression (a literal, a unique dotted constant such as
/// `settings.TITLE` or `__version__`, or a static f-string).
pub(super) fn resolve_static_string(expr: &str, consts: &ConstIndex) -> Option<String> {
    static_string_expr(expr.trim(), consts, &[]).or_else(|| consts.resolve_name(expr))
}

/// Report `hidden_from_schema` exclusions for `add_api_route` / `add_route`
/// registrations the OpenAPI schema does not include.
///
/// The registration is hidden when it sets `include_in_schema=False`, when
/// its owner router was constructed with `include_in_schema=False`, or when
/// every mount of its owner router is hidden by an `include_router` edge (or
/// ancestor router). Visible registrations are ignored: Nasca discovers
/// routes from decorators, so a visible `add_api_route` call produces neither
/// a task nor an exclusion (its path or owner are not validated either).
#[allow(clippy::too_many_arguments)]
pub(super) fn collect_api_route_exclusions(
    files: &[ParsedFile],
    modules: &ModuleIndex,
    file_idx: usize,
    mounts: &[Vec<Mount>],
    node_index: &HashMap<(usize, usize), usize>,
    call: &ApiRouteCall,
    exclusions: &mut Vec<AdapterExclusion>,
    seen_exclusions: &mut HashSet<RouteKey>,
) {
    let methods = if call.methods.is_empty() {
        vec![Method::Get]
    } else {
        call.methods.clone()
    };
    let owner = resolve_router_ref(files, modules, file_idx, &call.owner);
    let hidden = match owner {
        Some(owner) => {
            let owner_router = &files[owner.0].routers[owner.1];
            call.include_in_schema == Some(false)
                || owner_router.include_in_schema == Some(false)
                || !mounts[node_index[&owner]]
                    .iter()
                    .any(|mount| mount.include_in_schema)
        }
        // Without a resolved owner only the call's own flag can hide it.
        None => call.include_in_schema == Some(false),
    };
    if !hidden {
        return;
    }
    let declared = match &call.path {
        PathArg::Static { value, .. } => value.clone(),
        PathArg::Dynamic { .. } => {
            for method in methods {
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method,
                    DYNAMIC_PATH,
                    REASON_DYNAMIC_URL,
                );
            }
            return;
        }
        PathArg::Missing { .. } => {
            for method in methods {
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method,
                    UNKNOWN_PATH,
                    REASON_INVALID_URL,
                );
            }
            return;
        }
    };
    if !declared.is_empty() && !is_valid_route_path(&declared) {
        for method in methods {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                &declared,
                REASON_INVALID_URL,
            );
        }
        return;
    }
    let Some(owner) = resolve_router_ref(files, modules, file_idx, &call.owner) else {
        let path = join_route_paths(UNRESOLVED_ROUTER_PATH, &declared);
        for method in methods {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                &path,
                REASON_ROUTER_UNRESOLVED,
            );
        }
        return;
    };
    let owner_router = &files[owner.0].routers[owner.1];
    for mount in &mounts[node_index[&owner]] {
        let base = join_route_paths(&mount.prefix, owner_router.prefix.known());
        let mut full = join_route_paths(&base, &declared);
        if full.is_empty() {
            full = "/".to_owned();
        }
        for &method in &methods {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                &full,
                REASON_HIDDEN_FROM_SCHEMA,
            );
        }
    }
}

pub(super) fn declared_known(path: &PathArg) -> &str {
    match path {
        PathArg::Static { value, .. } => value,
        PathArg::Dynamic { .. } | PathArg::Missing { .. } => "",
    }
}

pub(super) fn push_exclusion(
    exclusions: &mut Vec<AdapterExclusion>,
    seen: &mut HashSet<RouteKey>,
    method: Method,
    path: &str,
    reason: &str,
) {
    let (path, reason) = if is_valid_route_path(path) {
        (path, reason)
    } else {
        (UNKNOWN_PATH, REASON_INVALID_URL)
    };
    if seen.insert(route_key(method, path)) {
        exclusions.push(AdapterExclusion::new(method, path, reason));
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_decl_routes(
    files: &[ParsedFile],
    file_idx: usize,
    mounts: &[Mount],
    owner_router: &RouterDecl,
    decl: &RouteDecl,
    known_schemas: &HashSet<String>,
    schema_citations: &HashMap<String, Citation>,
    aliases: &AliasIndex,
    auth_names: &HashSet<String>,
    inherited_dependencies: &[String],
    routes: &mut Vec<AdapterRoute>,
    exclusions: &mut Vec<AdapterExclusion>,
    seen_routes: &mut HashSet<RouteKey>,
    seen_exclusions: &mut HashSet<RouteKey>,
) {
    let method = decl.route.method;
    let declared = match &decl.route.path {
        PathArg::Static { value, .. } => value.clone(),
        PathArg::Dynamic { .. } => {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                DYNAMIC_PATH,
                REASON_DYNAMIC_URL,
            );
            return;
        }
        PathArg::Missing { .. } => {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                UNKNOWN_PATH,
                REASON_INVALID_URL,
            );
            return;
        }
    };
    if !declared.is_empty() && !is_valid_route_path(&declared) {
        push_exclusion(
            exclusions,
            seen_exclusions,
            method,
            &declared,
            REASON_INVALID_URL,
        );
        return;
    }
    let template = normalize_path_template(&declared);
    if !template.is_expressible() {
        push_exclusion(
            exclusions,
            seen_exclusions,
            method,
            &declared,
            REASON_UNSUPPORTED_PATH_TEMPLATE,
        );
        return;
    }

    let own = &owner_router.prefix;
    // FastAPI hides an operation from the OpenAPI schema when the route
    // decorator, its router, or any `include_router`/router constructor along
    // the mount path sets `include_in_schema=False`.
    let hidden = decl.route.include_in_schema == Some(false);
    for mount in mounts {
        let base = join_route_paths(&mount.prefix, own.known());
        let mut full = join_route_paths(&base, &declared);
        if full.is_empty() {
            full = "/".to_owned();
        }
        if hidden || !mount.include_in_schema {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                &full,
                REASON_HIDDEN_FROM_SCHEMA,
            );
            continue;
        }
        if !mount.resolved || !own.is_static() {
            let sentinel_base = join_route_paths(&base, UNRESOLVED_PREFIX_SEGMENT);
            let exclusion_path = join_route_paths(&sentinel_base, &declared);
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                &exclusion_path,
                REASON_ROUTER_PREFIX_UNRESOLVED,
            );
            continue;
        }
        if !is_valid_route_path(&full) {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                &full,
                REASON_INVALID_URL,
            );
            continue;
        }
        emit_route(
            files,
            file_idx,
            decl,
            owner_router,
            method,
            &full,
            &template,
            known_schemas,
            schema_citations,
            aliases,
            auth_names,
            inherited_dependencies,
            routes,
            exclusions,
            seen_routes,
            seen_exclusions,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_route(
    files: &[ParsedFile],
    file_idx: usize,
    decl: &RouteDecl,
    owner_router: &RouterDecl,
    method: Method,
    path: &str,
    template: &crate::adapters::path_template::PathTemplate,
    known_schemas: &HashSet<String>,
    schema_citations: &HashMap<String, Citation>,
    aliases: &AliasIndex,
    auth_names: &HashSet<String>,
    inherited_dependencies: &[String],
    routes: &mut Vec<AdapterRoute>,
    exclusions: &mut Vec<AdapterExclusion>,
    seen_routes: &mut HashSet<RouteKey>,
    seen_exclusions: &mut HashSet<RouteKey>,
) {
    let file = &files[file_idx];
    let handler_fits = span_fits(decl.handler.def_line, decl.handler.sig_end_line);
    if !handler_fits {
        push_exclusion(
            exclusions,
            seen_exclusions,
            method,
            path,
            REASON_HANDLER_SPAN_CAP,
        );
        return;
    }
    let handler_citation = build_citation(
        &file.lines,
        &file.rel,
        decl.handler.def_line,
        decl.handler.sig_end_line,
    );
    let Some(operation_citation) = select_operation_citation(files, file_idx, decl, method, path)
    else {
        let span_too_wide = decl.route.decorator_start.abs_diff(decl.handler.def_line)
            > MAX_SPAN_LINE_DIFF as usize;
        push_exclusion(
            exclusions,
            seen_exclusions,
            method,
            path,
            if span_too_wide {
                REASON_OPERATION_SPAN_CAP
            } else {
                REASON_OPERATION_ANCHOR
            },
        );
        return;
    };
    let key = route_key(method, path);
    if !seen_routes.insert(key) {
        return;
    }
    let (seeds, seed_unknown) = handler_seeds(files, file_idx, decl, aliases);
    let seed_set: HashSet<String> = seeds.iter().cloned().collect();
    let mut route = AdapterRoute::new(
        method,
        path,
        Transport::Http,
        operation_citation,
        handler_citation,
    )
    .with_security_hint(SecurityHint {
        requires_auth: decl_requires_auth(files, file_idx, decl, aliases, auth_names)
            || inherited_dependencies
                .iter()
                .chain(owner_router.dependencies.iter())
                .any(|dep| dependency_is_auth(dep, auth_names)),
    })
    .with_view_name(
        decl.route
            .name
            .clone()
            .unwrap_or_else(|| decl.handler.name.clone()),
    )
    .with_path_constraints(handler_path_constraints(
        files, file_idx, decl, template, aliases,
    ))
    .with_schema_seeds(seeds, seed_unknown);
    for schema in known_schemas {
        if seed_set.contains(schema.as_str())
            && let Some(citation) = schema_citations.get(schema)
        {
            route = route.with_nearby_schema_span(schema.clone(), citation.clone());
        }
    }
    routes.push(route);
}

/// Path-template constraints plus any `Path(..., pattern=...)` recorded on a
/// path parameter (the template constraint wins when both exist).
pub(super) fn handler_path_constraints(
    files: &[ParsedFile],
    file_idx: usize,
    decl: &RouteDecl,
    template: &crate::adapters::path_template::PathTemplate,
    aliases: &AliasIndex,
) -> BTreeMap<String, String> {
    let mut constraints = template.constraints.clone();
    for param in &decl.handler.params {
        if !template.parameters.contains(&param.name) {
            continue;
        }
        let combined = format!(
            "{} {}",
            param.annotation.as_deref().unwrap_or(""),
            param.default.as_deref().unwrap_or("")
        );
        let expanded = aliases.expand(&files[file_idx].aliases, &combined);
        let mut search = 0usize;
        while let Some(offset) = expanded[search..].find("pattern") {
            let idx = search + offset;
            let end = idx + "pattern".len();
            if !is_simple_boundary(&expanded, idx, end) {
                search = end;
                continue;
            }
            let after = skip_ws(&expanded, end);
            if expanded.as_bytes().get(after) != Some(&b'=') {
                search = end;
                continue;
            }
            let value_start = skip_ws(&expanded, after + 1);
            let value_end = scan_expression_end(&expanded, value_start);
            if let Some((value, _)) = element_static_value(&expanded[value_start..value_end]) {
                constraints.entry(param.name.clone()).or_insert(value);
            }
            search = value_end;
        }
    }
    constraints
}

// ---------------------------------------------------------------------------
// Handler facts: seeds, security, nearby schemas
// ---------------------------------------------------------------------------

/// Type refs and unknown flag derived from the handler signature and the
/// decorator's model arguments.
pub(super) fn handler_seeds(
    files: &[ParsedFile],
    file_idx: usize,
    decl: &RouteDecl,
    aliases: &AliasIndex,
) -> (Vec<String>, bool) {
    let file_aliases = &files[file_idx].aliases;
    let mut seeds: Vec<String> = Vec::new();
    for param in &decl.handler.params {
        if let Some(annotation) = &param.annotation {
            let expanded = aliases.expand(file_aliases, annotation);
            for name in collect_type_refs(&expanded) {
                if !seeds.contains(&name) {
                    seeds.push(name);
                }
            }
        }
    }
    for name in &decl.handler.return_refs {
        if !seeds.contains(name) {
            seeds.push(name.clone());
        }
    }
    for name in decl
        .route
        .response_models
        .iter()
        .chain(decl.route.response_schema_refs.iter())
    {
        if !seeds.contains(name) {
            seeds.push(name.clone());
        }
    }
    seeds.sort();
    seeds.dedup();
    let unknown = !decl.handler.has_annotation
        && decl.route.response_models.is_empty()
        && decl.route.response_schema_refs.is_empty();
    (seeds, unknown)
}

/// Auth-like dependency markers recognized in a dependency expression.
pub(super) const AUTH_MARKERS: &[&str] = &[
    "HTTPBearer",
    "HTTPBasic",
    "HTTPDigest",
    "APIKeyHeader",
    "APIKeyQuery",
    "APIKeyCookie",
    "OAuth2PasswordBearer",
    "OAuth2AuthorizationCodeBearer",
    "OpenIdConnect",
    "get_current_user",
    "get_current_active_user",
    "get_current_active_superuser",
    "get_current_superuser",
    "require_auth",
    "requires_auth",
    "verify_token",
    "auth_guard",
    "check_auth",
    "verify_auth",
];

/// Name fragments that mark a dependency as an auth guard, matched
/// case-insensitively anywhere in the dependency expression.
///
/// Deliberately narrow: a plain data dependency (`get_db`, `get_settings`,
/// `common_parameters`) contains none of these. `require` and `parent` cover
/// guards named for the resource they gate (`require_parent`,
/// `require_admin`); `auth`, `token`, `current_user`, `get_current`, `login`
/// and `permission` cover the common guard spellings.
pub(super) const AUTH_NAME_MARKERS: &[&str] = &[
    "auth",
    "token",
    "require",
    "parent",
    "current_user",
    "get_current",
    "login",
    "permission",
];

/// Whether a dependency expression looks like an auth guard.
///
/// Recognized evidence, in order: a `Security(...)` dependency (FastAPI uses
/// `Security` only for security schemes); a known security-scheme constructor
/// or guard name ([`AUTH_MARKERS`]); a variable bound to a security scheme
/// elsewhere in the tree (`auth_names`); or an auth-ish name fragment
/// ([`AUTH_NAME_MARKERS`]). Plain data dependencies match none of these.
pub(super) fn dependency_is_auth(expr: &str, auth_names: &HashSet<String>) -> bool {
    let trimmed = expr.trim();
    if trimmed.starts_with("Security(") {
        return true;
    }
    if AUTH_MARKERS.iter().any(|marker| trimmed.contains(marker)) {
        return true;
    }
    if auth_names.iter().any(|name| {
        trimmed
            .match_indices(name.as_str())
            .any(|(idx, _)| is_simple_boundary(trimmed, idx, idx + name.len()))
    }) {
        return true;
    }
    let lowered = trimmed.to_ascii_lowercase();
    AUTH_NAME_MARKERS
        .iter()
        .any(|marker| lowered.contains(marker))
}

/// Whether a route requires authentication according to dependency
/// heuristics (route decorator and handler parameters).
pub(super) fn decl_requires_auth(
    files: &[ParsedFile],
    file_idx: usize,
    decl: &RouteDecl,
    aliases: &AliasIndex,
    auth_names: &HashSet<String>,
) -> bool {
    let file = &files[file_idx];
    if decl
        .route
        .dependencies
        .iter()
        .any(|dep| dependency_is_auth(dep, auth_names))
    {
        return true;
    }
    for param in &decl.handler.params {
        let default = param.default.as_deref().unwrap_or("");
        let annotation = param.annotation.as_deref().unwrap_or("");
        let combined_text = format!("{annotation} {default}");
        let combined = aliases.expand(&file.aliases, &combined_text);
        if combined.contains("Depends(") || combined.contains("Security(") {
            for dep in extract_depends(&combined) {
                if dependency_is_auth(&dep, auth_names) {
                    return true;
                }
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Operation citation selection
// ---------------------------------------------------------------------------

pub(super) fn select_operation_citation(
    files: &[ParsedFile],
    file_idx: usize,
    decl: &RouteDecl,
    method: Method,
    path: &str,
) -> Option<Citation> {
    let file = &files[file_idx];
    let decorator_start = decl.route.decorator_start;
    let decorator_end = decl.route.decorator_end;
    let path_line = decl.route.path.line().max(decorator_start);
    let def_line = decl.handler.def_line;
    let sig_end = decl.handler.sig_end_line;
    let mut windows = vec![
        // Prefer a span carrying both the decorator and the handler, then
        // shrink only when the preferred window fails the anchor or the cap.
        (decorator_start, sig_end),
        (decorator_start, def_line),
        (decorator_start, decorator_end),
        (path_line, sig_end),
        (path_line, def_line),
        (decorator_start, path_line),
        (def_line, sig_end),
    ];
    windows.retain(|(start, end)| span_fits(*start, *end));
    let mut seen = HashSet::new();
    windows.retain(|window| seen.insert(*window));
    for (start, end) in windows {
        let citation = build_citation(&file.lines, &file.rel, start, end);
        if operation_anchor_matches_in(
            &citation.snippet,
            method.as_str(),
            path,
            AnchorLanguage::Python,
        ) {
            return Some(citation);
        }
    }
    None
}
