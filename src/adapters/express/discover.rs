//! Top-level Express repository discovery and route emission.

use super::*;

pub(super) struct ScannedFile {
    pub(super) rel: String,
    pub(super) lex: Lexed,
    pub(super) lines: LineMap,
}

pub(super) fn expand_methods(method: RouteMethod) -> Vec<Method> {
    match method {
        RouteMethod::One(method) => vec![method],
        RouteMethod::All => METHOD_ORDER.to_vec(),
    }
}

pub(super) fn push_route_exclusion(
    exclusions: &mut Vec<AdapterExclusion>,
    seen: &mut HashSet<RouteKey>,
    method: Method,
    path: &str,
    reason: &str,
) {
    let (path, reason) = if is_valid_route_path(path) {
        (path, reason)
    } else {
        (INVALID_PATH, REASON_INVALID_URL)
    };
    if seen.insert(route_key(method, path)) {
        exclusions.push(AdapterExclusion::new(method, path, reason));
    }
}

pub(super) fn select_operation_citation(
    file: &ScannedFile,
    raw: &RawRoute,
    method: Method,
    path: &str,
) -> Option<Citation> {
    let lines = &file.lines;
    let outer_start = lines.line_index(raw.call_start);
    let outer_end = lines.line_index(raw.call_close);
    let method_line = lines.line_index(raw.method_dot);
    let path_line = lines.line_index(raw.path.pos());
    let mut windows = vec![
        (outer_start, outer_end),
        (path_line.min(method_line), path_line.max(method_line)),
        (path_line, outer_end),
        (outer_start, path_line),
        (method_line, outer_end),
        (method_line, method_line),
        (path_line, path_line),
    ];
    windows.sort_by_key(|&(start, end)| (end.saturating_sub(start), start, end));
    windows.dedup();
    for (start, end) in windows {
        if end < start || end - start > MAX_SPAN_LINE_DIFF as usize {
            continue;
        }
        let citation = lines.citation(&file.rel, start, end);
        let stripped = strip_comments_in(&citation.snippet, AnchorLanguage::JavaScript);
        if operation_anchor_matches_in(&stripped, method.as_str(), path, AnchorLanguage::JavaScript)
        {
            return Some(citation);
        }
    }
    None
}

pub(super) fn resolve_handler(
    file: &ScannedFile,
    file_index: usize,
    raw: &RawRoute,
    handlers: &HashMap<String, HandlerDecl>,
    known_schemas: &HashSet<String>,
    operation: &Citation,
    types: &HandlerTypeIndex<'_>,
) -> (Citation, Vec<String>, bool) {
    let Some((s, e)) = raw.handler else {
        return (operation.clone(), Vec::new(), true);
    };
    let (s, e) = trim_range(&file.lex.no_comments, s, e);
    let expr = trim_whitespace_slice(&file.lex.no_comments, s, e);
    if is_simple_js_ident(expr) {
        if let Some(decl) = handlers.get(expr) {
            let slice = file
                .lex
                .no_comments
                .get(decl.start..decl.body_end.min(file.lex.no_comments.len()))
                .unwrap_or("");
            let legacy = scan_handler_seeds(slice, known_schemas);
            let (inferred, inferred_known) =
                types.infer_handler(file_index, decl.start, decl.body_end);
            let unknown = handler_unknown(&legacy, inferred_known);
            return (
                decl.citation.clone(),
                merge_handler_seeds(legacy.seeds, inferred),
                unknown,
            );
        }
        return (operation.clone(), Vec::new(), true);
    }
    let slice = file
        .lex
        .no_comments
        .get(s..e.min(file.lex.no_comments.len()))
        .unwrap_or("");
    let legacy = scan_handler_seeds(slice, known_schemas);
    let (inferred, inferred_known) = types.infer_handler(file_index, s, e);
    let unknown = handler_unknown(&legacy, inferred_known);
    (
        operation.clone(),
        merge_handler_seeds(legacy.seeds, inferred),
        unknown,
    )
}

/// Combine the legacy generic scan with the typed inference pass: an unknown
/// from either wins. The legacy scan only has an opinion when it actually saw
/// a typed `Request`/`Response` generic; with none it neither confirms nor
/// denies (issue #157).
pub(super) fn handler_unknown(legacy: &LegacyHandlerSeeds, inferred_known: bool) -> bool {
    !inferred_known || (legacy.saw_typed_generic && legacy.unresolved)
}

pub(super) fn merge_handler_seeds(seeds: Vec<String>, inferred: BTreeSet<String>) -> Vec<String> {
    let mut merged: BTreeSet<String> = seeds.into_iter().collect();
    merged.extend(inferred);
    merged.into_iter().collect()
}

pub(super) fn exclusion_for_mount(prefix: &Prefix) -> (Method, String, &'static str) {
    match prefix {
        Prefix::Dynamic => (Method::Get, DYNAMIC_PATH.to_owned(), REASON_DYNAMIC_URL),
        Prefix::Invalid => (Method::Get, INVALID_PATH.to_owned(), REASON_INVALID_URL),
        Prefix::Unsupported => (
            Method::Get,
            UNSUPPORTED_PATH.to_owned(),
            REASON_UNSUPPORTED_PATH,
        ),
        Prefix::Static(prefix) => {
            if prefix.is_empty() || prefix == "/" {
                (
                    Method::Get,
                    UNRESOLVED_MOUNT_SEGMENT.to_owned(),
                    REASON_MOUNTED_ROUTER_UNRESOLVED,
                )
            } else if is_valid_route_path(prefix) {
                (
                    Method::Get,
                    join_route_paths(prefix.trim_end_matches('/'), UNRESOLVED_MOUNT_SEGMENT),
                    REASON_MOUNTED_ROUTER_UNRESOLVED,
                )
            } else {
                (Method::Get, INVALID_PATH.to_owned(), REASON_INVALID_URL)
            }
        }
    }
}

pub(super) fn discover_repo(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> Result<AdapterDiscovery, AdapterError> {
    let (files, mut exclusions) = collect_js_files(repo, includes, options.include_tests)?;
    let mut scanned = Vec::with_capacity(files.len());
    for (rel, path) in files {
        let source = fs::read_to_string(&path)
            .map_err(|err| AdapterError::new(format!("express: failed to read {rel}: {err}")))?;
        let lines = LineMap::new(&source);
        let lex = lex_js(&source);
        scanned.push(ScannedFile { rel, lex, lines });
    }

    // Index per-file declarations first: schema property parsing needs class
    // declarations and imports to tell when a class shadows a same-named alias.
    let mut models = Vec::with_capacity(scanned.len());
    for file in &scanned {
        let analysis = collect_decls(&file.lex);
        let handlers = scan_handler_decls(&file.lex, &file.lines, &file.rel);
        let scan = scan_calls(file, &analysis);
        let imports = collect_import_bindings(&file.lex);
        let exports = collect_export_bindings(&file.lex, &analysis);
        models.push(FileModel {
            analysis,
            handlers,
            scan,
            imports,
            exports,
        });
    }
    let by_path: HashMap<String, usize> = scanned
        .iter()
        .enumerate()
        .map(|(index, file)| (file.rel.clone(), index))
        .collect();
    let file_types: Vec<FileTypes> = scanned
        .iter()
        .map(|file| scan_file_types(&file.lex))
        .collect();

    // Phase 1.5 schemas first so handler seed extraction can filter by
    // discovered interface/type names.
    // Named type aliases (string-literal unions and other non-object aliases)
    // are resolved first so interface properties can map them to their
    // underlying schema type instead of an opaque object (issue #157).
    let mut raw_aliases = Vec::new();
    for file in &scanned {
        raw_aliases.extend(collect_ts_alias_decls(&file.lex));
    }
    let aliases = resolve_ts_aliases(&raw_aliases);
    // A class in the declaring file shadows a same-named global alias, so
    // schema property parsing uses a per-file alias map with those names
    // suppressed (issue #157).
    let file_aliases: Vec<TsAliases> = (0..scanned.len())
        .map(|file_index| {
            let mut scoped = aliases.clone();
            scoped.retain(|name, _| {
                resolve_class_decl(&file_types, &scanned, &models, &by_path, file_index, name)
                    .is_none()
            });
            scoped
        })
        .collect();
    let mut raw_drafts = Vec::new();
    let mut seen_schema_names = HashSet::new();
    for (file_index, file) in scanned.iter().enumerate() {
        for draft in scan_ts_schemas(
            &file.lex,
            &file.lines,
            &file.rel,
            &file_aliases[file_index],
            file_index,
        ) {
            if seen_schema_names.insert(draft.name.clone()) {
                raw_drafts.push(draft);
            }
        }
    }
    let resolved_drafts = resolve_ts_schema_drafts(&raw_drafts);
    let known_schemas: HashSet<String> = resolved_drafts
        .iter()
        .map(|draft| draft.name.clone())
        .collect();
    // Field shapes keyed by schema name, for member access on a typed value
    // (`order.totals`). Each property keeps the file that declared its schema
    // so class names in its type resolve through that file's imports.
    let schema_fields: SchemaFields = resolved_drafts
        .iter()
        .map(|draft| {
            (
                draft.name.clone(),
                draft
                    .properties
                    .iter()
                    .map(|prop| {
                        (
                            prop.name.clone(),
                            (
                                prop.declaring_file,
                                prop.type_name.clone(),
                                prop.type_refs.clone(),
                            ),
                        )
                    })
                    .collect(),
            )
        })
        .collect();
    let mut schemas: Vec<AdapterSchema> = resolved_drafts
        .into_iter()
        .map(TsSchemaDraft::into_adapter_schema)
        .collect();
    schemas.sort_by(|left, right| left.name.cmp(&right.name));

    let mut resolvable = known_schemas.clone();
    resolvable.extend(aliases.keys().cloned());
    let mut known_classes = HashSet::new();
    for types in &file_types {
        resolvable.extend(types.functions.keys().cloned());
        resolvable.extend(types.classes.keys().cloned());
        known_classes.extend(types.classes.keys().cloned());
    }
    let type_index = HandlerTypeIndex {
        files: &scanned,
        file_types: &file_types,
        models: &models,
        by_path: &by_path,
        known_schemas: &known_schemas,
        aliases: &aliases,
        resolvable: &resolvable,
        known_classes: &known_classes,
        schema_fields: &schema_fields,
    };

    let mut routes = Vec::new();
    let mut seen_routes = HashSet::new();
    let mut seen_route_exclusions = HashSet::new();
    let (unresolved_exclusions, propagation, fail_closed) = {
        let mut resolver = Resolver::new(&scanned, &models, &by_path);
        let (edges, unresolved) = resolver.resolve_mounts();
        let exported_nodes = resolver.compute_exported_nodes();
        let propagation = resolver.propagate_prefixes(&edges, &exported_nodes);
        let fail_closed = resolver.fail_closed_nodes(&edges, &propagation, &exported_nodes);
        (unresolved, propagation, fail_closed)
    };
    for exclusion in unresolved_exclusions {
        if seen_route_exclusions.insert(route_key(exclusion.method, &exclusion.path)) {
            exclusions.push(exclusion);
        }
    }
    // Dropped mount prefixes (too long, global budget, per-node cap, or a
    // mount cycle) are reported instead of silently rooting the child.
    for (_, issue, prefix) in &propagation.issues {
        let exclusion = mount_issue_exclusion(*issue, prefix);
        if seen_route_exclusions.insert(route_key(exclusion.method, &exclusion.path)) {
            exclusions.push(exclusion);
        }
    }

    for (file_index, file) in scanned.iter().enumerate() {
        let handlers = &models[file_index].handlers;
        for raw in &models[file_index].scan.routes {
            let methods = expand_methods(raw.method);
            let node = NodeId {
                file: file_index,
                name: raw.receiver.clone(),
            };
            let local_static = match &raw.path {
                PathArg::Static { value, .. } if is_valid_route_path(value) => Some(value.clone()),
                _ => None,
            };
            let mut receiver_prefixes: Vec<Prefix> = propagation
                .prefixes
                .get(&node)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect();
            if receiver_prefixes.is_empty() {
                if fail_closed.contains(&node) || propagation.incoming.contains(&node) {
                    // Fail closed: an exported router with no resolved mount
                    // is never emitted at the root. Report the same reason a
                    // prefixed route would report for its path shape.
                    match &raw.path {
                        PathArg::Dynamic { .. } => {
                            for method in &methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_route_exclusions,
                                    *method,
                                    DYNAMIC_PATH,
                                    REASON_DYNAMIC_URL,
                                );
                            }
                        }
                        PathArg::RegexUnsupported { .. } => {
                            for method in &methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_route_exclusions,
                                    *method,
                                    UNSUPPORTED_PATH,
                                    REASON_UNSUPPORTED_PATH,
                                );
                            }
                        }
                        PathArg::Missing { .. } => {
                            for method in &methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_route_exclusions,
                                    *method,
                                    INVALID_PATH,
                                    REASON_MISSING_PATH,
                                );
                            }
                        }
                        PathArg::Static { .. } if local_static.is_none() => {
                            for method in &methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_route_exclusions,
                                    *method,
                                    INVALID_PATH,
                                    REASON_INVALID_URL,
                                );
                            }
                        }
                        PathArg::Static { .. } => {
                            let path = local_static.as_deref().unwrap_or(INVALID_PATH);
                            let reason = propagation
                                .issues
                                .iter()
                                .find(|(issue_node, _, _)| issue_node == &node)
                                .map_or(REASON_MOUNTED_ROUTER_UNRESOLVED, |(_, issue, _)| {
                                    mount_issue_reason(*issue)
                                });
                            for method in &methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_route_exclusions,
                                    *method,
                                    path,
                                    reason,
                                );
                            }
                        }
                    }
                    continue;
                }
                receiver_prefixes.push(Prefix::Static(String::new()));
            }
            for prefix in &receiver_prefixes {
                match &raw.path {
                    PathArg::Dynamic { .. } => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                DYNAMIC_PATH,
                                REASON_DYNAMIC_URL,
                            );
                        }
                        continue;
                    }
                    PathArg::RegexUnsupported { .. } => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                UNSUPPORTED_PATH,
                                REASON_UNSUPPORTED_PATH,
                            );
                        }
                        continue;
                    }
                    PathArg::Missing { .. } => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_MISSING_PATH,
                            );
                        }
                        continue;
                    }
                    PathArg::Static { .. } if local_static.is_none() => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_INVALID_URL,
                            );
                        }
                        continue;
                    }
                    PathArg::Static { .. } => {}
                }
                let path = match prefix {
                    Prefix::Static(prefix) => {
                        let joined =
                            join_route_paths(prefix, local_static.as_deref().unwrap_or("/"));
                        if is_valid_route_path(&joined) {
                            joined
                        } else {
                            for method in &methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_route_exclusions,
                                    *method,
                                    INVALID_PATH,
                                    REASON_INVALID_URL,
                                );
                            }
                            continue;
                        }
                    }
                    Prefix::Dynamic => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                DYNAMIC_PATH,
                                REASON_DYNAMIC_URL,
                            );
                        }
                        continue;
                    }
                    Prefix::Invalid => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_INVALID_URL,
                            );
                        }
                        continue;
                    }
                    Prefix::Unsupported => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                UNSUPPORTED_PATH,
                                REASON_UNSUPPORTED_PATH,
                            );
                        }
                        continue;
                    }
                };
                // Optional segments and wildcards cannot be expressed as an
                // OpenAPI path template; report them instead of emitting the
                // raw Express syntax.
                let template = normalize_path_template(&path);
                if !template.is_expressible() {
                    for method in &methods {
                        push_route_exclusion(
                            &mut exclusions,
                            &mut seen_route_exclusions,
                            *method,
                            &path,
                            REASON_UNSUPPORTED_PATH_TEMPLATE,
                        );
                    }
                    continue;
                }
                for method in &methods {
                    let Some(operation_citation) =
                        select_operation_citation(file, raw, *method, &path)
                    else {
                        push_route_exclusion(
                            &mut exclusions,
                            &mut seen_route_exclusions,
                            *method,
                            &path,
                            REASON_OPERATION_SPAN_CAP,
                        );
                        continue;
                    };
                    if !seen_routes.insert(route_key(*method, &path)) {
                        continue;
                    }
                    let (handler_citation, seeds, seed_unknown) = resolve_handler(
                        file,
                        file_index,
                        raw,
                        handlers,
                        &known_schemas,
                        &operation_citation,
                        &type_index,
                    );
                    routes.push(
                        AdapterRoute::new(
                            *method,
                            path.clone(),
                            Transport::Http,
                            operation_citation,
                            handler_citation,
                        )
                        .with_schema_seeds(seeds, seed_unknown)
                        .with_path_constraints(template.constraints.clone()),
                    );
                }
            }
        }
    }

    exclusions.retain(|exclusion| {
        exclusion.is_test_code()
            || !seen_routes.contains(&route_key(exclusion.method, &exclusion.path))
    });
    exclusions.sort_by(|left, right| {
        (left.path.as_str(), left.reason.as_str(), left.method.rank()).cmp(&(
            right.path.as_str(),
            right.reason.as_str(),
            right.method.rank(),
        ))
    });

    Ok(AdapterDiscovery {
        routes,
        schemas,
        exclusions,
        ..AdapterDiscovery::empty()
    })
}
