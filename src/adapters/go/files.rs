//! Repository detection, Go file walking, discovery orchestration, and HTTP status symbols.

use super::*;

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

struct DetectBudget {
    files: usize,
}

impl DetectBudget {
    pub(super) fn new() -> Self {
        Self {
            files: MAX_DETECT_FILES,
        }
    }

    pub(super) fn take(&mut self) -> bool {
        if self.files == 0 {
            return false;
        }
        self.files -= 1;
        true
    }

    fn exhausted(&self) -> bool {
        self.files == 0
    }
}

pub(super) fn detect_walk(dir: &Path) -> bool {
    let mut budget = DetectBudget::new();
    detect_walk_bounded(dir, 0, &mut budget)
}

fn detect_walk_bounded(dir: &Path, depth: usize, budget: &mut DetectBudget) -> bool {
    if depth > MAX_DETECT_DEPTH || budget.exhausted() {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    children.sort();
    for path in children {
        if budget.exhausted() {
            return false;
        }
        let name = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        if should_skip_name(&name) {
            continue;
        }
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if metadata.is_dir() {
            if detect_walk_bounded(&path, depth + 1, budget) {
                return true;
            }
            continue;
        }
        if !metadata.is_file() || metadata.len() > MAX_DETECT_FILE_BYTES || !budget.take() {
            continue;
        }
        if name == "go.mod" {
            if let Ok(content) = fs::read_to_string(&path)
                && go_mod_mentions_chi(&content)
            {
                return true;
            }
        } else if name.ends_with(".go")
            && let Ok(content) = fs::read_to_string(&path)
            && go_source_mentions_router(&content)
        {
            return true;
        }
    }
    false
}

fn go_mod_mentions_chi(content: &str) -> bool {
    content.contains("github.com/go-chi/chi")
}

/// Detection reads import paths from string literals: comments are masked,
/// strings are intentionally kept.
fn go_source_mentions_router(content: &str) -> bool {
    let lexed = lex_go(content);
    lexed.no_comments.contains("net/http") || lexed.no_comments.contains("github.com/go-chi/chi")
}

// ---------------------------------------------------------------------------
// File collection
// ---------------------------------------------------------------------------

type CollectedGoFiles = (Vec<(String, PathBuf)>, Vec<AdapterExclusion>);

fn collect_go_files(
    repo: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
) -> Result<CollectedGoFiles, AdapterError> {
    let mut out = Vec::new();
    let mut exclusions = Vec::new();
    walk_go_repo(
        repo,
        repo,
        includes,
        include_tests,
        &mut out,
        &mut exclusions,
    )?;
    out.sort_by(|left, right| left.0.cmp(&right.0));
    exclusions.sort_by(|left, right| left.path.cmp(&right.path));
    Ok((out, exclusions))
}

fn is_go_test_path(rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    let Some((file_name, directories)) = segments.split_last() else {
        return false;
    };
    file_name.ends_with("_test.go") || directories.contains(&"testdata")
}

fn walk_go_repo(
    repo: &Path,
    dir: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
    out: &mut Vec<(String, PathBuf)>,
    exclusions: &mut Vec<AdapterExclusion>,
) -> Result<(), AdapterError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        AdapterError::new(format!(
            "go: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "go: failed to read directory entry in {}: {err}",
                dir.display()
            ))
        })?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if should_skip_name(&name) {
            continue;
        }
        let file_type = entry.file_type().map_err(|err| {
            AdapterError::new(format!(
                "go: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_go_repo(repo, &path, includes, include_tests, out, exclusions)?;
        } else if file_type.is_file() && name.ends_with(".go") {
            let rel = path
                .strip_prefix(repo)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if includes.is_empty() || includes.iter().any(|glob| glob.matches_path(&rel)) {
                if !include_tests && is_go_test_path(&rel) {
                    exclusions.push(AdapterExclusion::test_code(rel));
                } else {
                    out.push((rel, path));
                }
            }
        }
    }
    Ok(())
}

fn should_skip_name(name: &str) -> bool {
    name.starts_with('.') || SKIP_DIRS.contains(&name)
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

fn read_module_path(repo: &Path) -> Option<String> {
    let content = fs::read_to_string(repo.join("go.mod")).ok()?;
    for line in content.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("module") {
            let module = rest.trim().trim_matches('"');
            if !module.is_empty() {
                return Some(module.to_owned());
            }
        }
    }
    None
}

fn push_route_exclusion(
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

fn select_operation_citation(
    file: &ParsedFile,
    call: &GoCall,
    method: Method,
    path: &str,
) -> Option<Citation> {
    let lines = &file.lines;
    let outer_start = lines.line_index(call.dot);
    let outer_end = lines.line_index(call.close);
    let path_line = call
        .arg(0)
        .map_or(outer_start, |(start, _)| lines.line_index(start));
    let method_line = outer_start;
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
        let citation = file.citation(start, end);
        let stripped = strip_comments_in(&citation.snippet, AnchorLanguage::Go);
        if operation_anchor_matches_in(&stripped, method.as_str(), path, AnchorLanguage::Go) {
            return Some(citation);
        }
    }
    None
}

pub(super) fn discover_repo(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> Result<AdapterDiscovery, AdapterError> {
    let (files, mut exclusions) = collect_go_files(repo, includes, options.include_tests)?;
    let mut parsed = Vec::with_capacity(files.len());
    for (index, (rel, path)) in files.iter().enumerate() {
        let source = fs::read_to_string(path)
            .map_err(|err| AdapterError::new(format!("go: failed to read {rel}: {err}")))?;
        parsed.push(parse_go_file(rel.clone(), source, index));
    }

    let module_path = read_module_path(repo);
    let mut graph = RouterGraph::new(&parsed, module_path.clone());
    graph.apply_all_inits();
    let calls: Vec<Vec<GoCall>> = parsed
        .iter()
        .map(|file| scan_calls(file.masked()))
        .collect();
    graph.prepare_prefix_calls(&calls);

    let schema_set = build_schema_set(&parsed);
    let schema_spans = schema_set.spans.clone();
    let handlers = func_index(&parsed);

    let mut routes: Vec<AdapterRoute> = Vec::new();
    let mut seen_routes: HashSet<RouteKey> = HashSet::new();
    let mut seen_exclusions: HashSet<RouteKey> = HashSet::new();

    for (file_index, file_calls) in calls.iter().enumerate() {
        let file = &parsed[file_index];
        for call in file_calls {
            let Some(registration) =
                classify_registration(&parsed, file_index, module_path.as_deref(), call)
            else {
                continue;
            };
            if registration.methods.is_empty() {
                // A `Method(<unresolved or unmodelled>, path, h)` registration:
                // report the path instead of silently dropping the route.
                let path = match &registration.path {
                    PathArg::Static(path) => path.clone(),
                    _ => DYNAMIC_PATH.to_owned(),
                };
                let reason = if registration.unsupported_method.is_some() {
                    REASON_UNSUPPORTED_METHOD
                } else {
                    REASON_DYNAMIC_URL
                };
                push_route_exclusion(
                    &mut exclusions,
                    &mut seen_exclusions,
                    Method::Get,
                    &path,
                    reason,
                );
                continue;
            }
            // `http` is the standard-library package unless a local binding
            // shadows it; any other receiver must resolve to a real router.
            let root_http = call
                .receiver
                .as_ref()
                .is_some_and(|receiver| receiver.fields.is_empty() && receiver.base == "http");
            let http_shadowed = root_http
                && graph
                    .resolve_binding(file_index, "http", call.open)
                    .is_some();
            let receiver_outcome = call
                .receiver
                .as_ref()
                .map_or(ReceiverOutcome::NotRouter, |receiver| {
                    graph.resolve_receiver(file_index, receiver, call.open, &call.callee)
                });
            let binding = match receiver_outcome {
                ReceiverOutcome::Router(binding) => Some(binding),
                ReceiverOutcome::NotRouter if root_http && !http_shadowed => None,
                ReceiverOutcome::NotRouter => continue,
                ReceiverOutcome::Unresolved => {
                    // A selector that could be a router field: fail closed with
                    // an exclusion, never a silent zero-route file.
                    for method in &registration.methods {
                        match &registration.path {
                            PathArg::Static(path) => push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                path,
                                REASON_ROUTER_UNRESOLVED,
                            ),
                            PathArg::Dynamic => push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                DYNAMIC_PATH,
                                REASON_DYNAMIC_URL,
                            ),
                            PathArg::Unsupported => push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                UNSUPPORTED_PATH,
                                REASON_UNSUPPORTED_PATH,
                            ),
                            PathArg::Invalid => push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_INVALID_URL,
                            ),
                            PathArg::Missing => push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_MISSING_PATH,
                            ),
                        }
                    }
                    continue;
                }
            };
            let outcome = match &binding {
                Some(binding) => graph.prefixes(binding),
                None => PrefixOutcome {
                    prefixes: BTreeSet::from([String::new()]),
                    fail_closed: false,
                },
            };
            let local_path = match &registration.path {
                PathArg::Static(path) => Some(path.clone()),
                _ => None,
            };
            if outcome.prefixes.is_empty() {
                if let Some(path) = &local_path {
                    for method in &registration.methods {
                        push_route_exclusion(
                            &mut exclusions,
                            &mut seen_exclusions,
                            *method,
                            path,
                            REASON_MOUNTED_ROUTER_UNRESOLVED,
                        );
                    }
                }
                continue;
            }
            for prefix in &outcome.prefixes {
                let path = match &registration.path {
                    PathArg::Static(local) => {
                        let joined = join_route_paths(prefix, local);
                        if !is_valid_route_path(&joined) {
                            for method in &registration.methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_exclusions,
                                    *method,
                                    INVALID_PATH,
                                    REASON_INVALID_URL,
                                );
                            }
                            continue;
                        }
                        joined
                    }
                    PathArg::Dynamic => {
                        for method in &registration.methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                DYNAMIC_PATH,
                                REASON_DYNAMIC_URL,
                            );
                        }
                        continue;
                    }
                    PathArg::Unsupported => {
                        for method in &registration.methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                UNSUPPORTED_PATH,
                                REASON_UNSUPPORTED_PATH,
                            );
                        }
                        continue;
                    }
                    PathArg::Invalid => {
                        for method in &registration.methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_INVALID_URL,
                            );
                        }
                        continue;
                    }
                    PathArg::Missing => {
                        for method in &registration.methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_MISSING_PATH,
                            );
                        }
                        continue;
                    }
                };
                let template = normalize_path_template(&path);
                if !template.is_expressible() {
                    for method in &registration.methods {
                        push_route_exclusion(
                            &mut exclusions,
                            &mut seen_exclusions,
                            *method,
                            &path,
                            REASON_UNSUPPORTED_PATH_TEMPLATE,
                        );
                    }
                    continue;
                }
                for method in &registration.methods {
                    let Some(operation_citation) =
                        select_operation_citation(file, call, *method, &path)
                    else {
                        push_route_exclusion(
                            &mut exclusions,
                            &mut seen_exclusions,
                            *method,
                            &path,
                            REASON_OPERATION_SPAN_CAP,
                        );
                        continue;
                    };
                    if !seen_routes.insert(route_key(*method, &path)) {
                        continue;
                    }
                    let handler = resolve_handler(
                        &parsed,
                        module_path.as_deref(),
                        &handlers,
                        &calls,
                        file_index,
                        registration.handler,
                        &operation_citation,
                    );
                    let body = handler
                        .func
                        .as_ref()
                        .and_then(|func| Some((func.body_open?, func.body_close?)));
                    let (mut seeds, mut seed_unknown, mut nearby) = analyze_seeds(
                        &parsed[handler.func.as_ref().map_or(file_index, |func| func.file)],
                        handler.func.as_ref(),
                        body,
                        &schema_spans,
                    );
                    for wrapper in &handler.wrapper_closures {
                        let wrapper_body = wrapper.body_open.zip(wrapper.body_close);
                        let (extra_seeds, extra_unknown, extra_nearby) = analyze_seeds(
                            &parsed[wrapper.file],
                            Some(wrapper),
                            wrapper_body,
                            &schema_spans,
                        );
                        seeds.extend(extra_seeds);
                        seed_unknown |= extra_unknown;
                        nearby.extend(extra_nearby);
                    }
                    seeds.sort();
                    seeds.dedup();
                    let mut route = AdapterRoute::new(
                        *method,
                        path.clone(),
                        Transport::Http,
                        operation_citation,
                        handler.citation,
                    )
                    .with_schema_seeds(seeds, seed_unknown || handler.unknown)
                    .with_path_constraints(template.constraints.clone());
                    for (name, span) in nearby {
                        route = route.with_nearby_schema_span(name, span);
                    }
                    routes.push(route);
                }
            }
        }
    }

    for path in graph.unresolved_mount_exclusions.clone() {
        push_route_exclusion(
            &mut exclusions,
            &mut seen_exclusions,
            Method::Get,
            &path,
            REASON_MOUNTED_ROUTER_UNRESOLVED,
        );
    }
    for (binding, path, reason) in graph.dynamic_prefix_exclusions.clone() {
        let prefix = graph.known_prefix(&binding);
        let full = join_prefix(&prefix, &path);
        push_route_exclusion(
            &mut exclusions,
            &mut seen_exclusions,
            Method::Get,
            &full,
            reason,
        );
    }
    for (path, reason) in graph.prefix_limit_exclusions.clone() {
        push_route_exclusion(
            &mut exclusions,
            &mut seen_exclusions,
            Method::Get,
            &path,
            reason,
        );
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
        schemas: schema_set.schemas,
        exclusions,
        ..AdapterDiscovery::empty()
    })
}

// ---------------------------------------------------------------------------
// Status symbols
// ---------------------------------------------------------------------------

pub(super) fn go_status_symbols(code: u16) -> &'static [&'static str] {
    match code {
        100 => &["http.StatusContinue"],
        101 => &["http.StatusSwitchingProtocols"],
        102 => &["http.StatusProcessing"],
        103 => &["http.StatusEarlyHints"],
        200 => &["http.StatusOK"],
        201 => &["http.StatusCreated"],
        202 => &["http.StatusAccepted"],
        203 => &["http.StatusNonAuthoritativeInfo"],
        204 => &["http.StatusNoContent"],
        205 => &["http.StatusResetContent"],
        206 => &["http.StatusPartialContent"],
        207 => &["http.StatusMultiStatus"],
        208 => &["http.StatusAlreadyReported"],
        226 => &["http.StatusIMUsed"],
        300 => &["http.StatusMultipleChoices"],
        301 => &["http.StatusMovedPermanently"],
        302 => &["http.StatusFound"],
        303 => &["http.StatusSeeOther"],
        304 => &["http.StatusNotModified"],
        305 => &["http.StatusUseProxy"],
        // 306 is reserved/unused in net/http and has no Status constant.
        307 => &["http.StatusTemporaryRedirect"],
        308 => &["http.StatusPermanentRedirect"],
        400 => &["http.StatusBadRequest"],
        401 => &["http.StatusUnauthorized"],
        402 => &["http.StatusPaymentRequired"],
        403 => &["http.StatusForbidden"],
        404 => &["http.StatusNotFound"],
        405 => &["http.StatusMethodNotAllowed"],
        406 => &["http.StatusNotAcceptable"],
        407 => &["http.StatusProxyAuthRequired"],
        408 => &["http.StatusRequestTimeout"],
        409 => &["http.StatusConflict"],
        410 => &["http.StatusGone"],
        411 => &["http.StatusLengthRequired"],
        412 => &["http.StatusPreconditionFailed"],
        413 => &["http.StatusRequestEntityTooLarge"],
        414 => &["http.StatusRequestURITooLong"],
        415 => &["http.StatusUnsupportedMediaType"],
        416 => &["http.StatusRequestedRangeNotSatisfiable"],
        417 => &["http.StatusExpectationFailed"],
        418 => &["http.StatusTeapot"],
        421 => &["http.StatusMisdirectedRequest"],
        422 => &["http.StatusUnprocessableEntity"],
        423 => &["http.StatusLocked"],
        424 => &["http.StatusFailedDependency"],
        425 => &["http.StatusTooEarly"],
        426 => &["http.StatusUpgradeRequired"],
        428 => &["http.StatusPreconditionRequired"],
        429 => &["http.StatusTooManyRequests"],
        431 => &["http.StatusRequestHeaderFieldsTooLarge"],
        451 => &["http.StatusUnavailableForLegalReasons"],
        500 => &["http.StatusInternalServerError"],
        501 => &["http.StatusNotImplemented"],
        502 => &["http.StatusBadGateway"],
        503 => &["http.StatusServiceUnavailable"],
        504 => &["http.StatusGatewayTimeout"],
        505 => &["http.StatusHTTPVersionNotSupported"],
        506 => &["http.StatusVariantAlsoNegotiates"],
        507 => &["http.StatusInsufficientStorage"],
        508 => &["http.StatusLoopDetected"],
        510 => &["http.StatusNotExtended"],
        511 => &["http.StatusNetworkAuthenticationRequired"],
        _ => &[],
    }
}
