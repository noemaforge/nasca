//! Detection, repository file collection, and top-level Blood discovery.

use super::*;

pub(super) struct DetectBudget {
    pub(super) files: usize,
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

    pub(super) fn exhausted(&self) -> bool {
        self.files == 0
    }
}

pub(super) fn detect_walk(dir: &Path) -> bool {
    let mut budget = DetectBudget::new();
    detect_walk_bounded(dir, 0, &mut budget)
}

pub(super) fn detect_walk_bounded(dir: &Path, depth: usize, budget: &mut DetectBudget) -> bool {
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
        if name.ends_with(".blood")
            && let Ok(content) = fs::read_to_string(&path)
            && blood_source_looks_http(&content)
        {
            return true;
        }
    }
    false
}

/// Check masked Blood source code for HTTP route declarations or
/// `@derive(std.Json)` paired with `http.` usage.
pub(super) fn blood_source_looks_http(source: &str) -> bool {
    let raw_lines = split_lines_no_cr(source);
    let line_refs: Vec<&str> = raw_lines.iter().map(String::as_str).collect();
    let scanned_lines = lexical::scan_text(Family::Blood, &line_refs);
    let scanned = scanned_lines.join("\n");
    let code = mask_string_interiors(&scanned);

    if contains_ident(&code, "RouterBuilder") {
        return true;
    }
    let has_http_api = has_derive_containing(&code, &["http", "Api"]);
    if has_http_api {
        return true;
    }
    has_derive_containing(&code, &["std", "Json"]) && contains_dot_prefix(&code, "http")
}

pub(super) type CollectedBloodFiles = (Vec<(String, PathBuf)>, Vec<AdapterExclusion>);

pub(super) fn collect_blood_files(
    repo: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
) -> Result<CollectedBloodFiles, AdapterError> {
    let mut out = Vec::new();
    let mut exclusions = Vec::new();
    walk_blood_repo(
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

pub(super) fn is_blood_test_path(rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    let Some((file_name, directories)) = segments.split_last() else {
        return false;
    };
    file_name.ends_with("_tests.blood")
        || file_name.ends_with("_test.blood")
        || directories
            .iter()
            .any(|seg| matches!(*seg, "tests" | "testdata"))
}

pub(super) fn walk_blood_repo(
    repo: &Path,
    dir: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
    out: &mut Vec<(String, PathBuf)>,
    exclusions: &mut Vec<AdapterExclusion>,
) -> Result<(), AdapterError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        AdapterError::new(format!(
            "blood: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "blood: failed to read directory entry in {}: {err}",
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
                "blood: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_blood_repo(repo, &path, includes, include_tests, out, exclusions)?;
        } else if file_type.is_file() && name.ends_with(".blood") {
            let rel = path
                .strip_prefix(repo)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if includes.is_empty() || includes.iter().any(|glob| glob.matches_path(&rel)) {
                if !include_tests && is_blood_test_path(&rel) {
                    exclusions.push(AdapterExclusion::test_code(rel));
                } else {
                    out.push((rel, path));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn should_skip_name(name: &str) -> bool {
    name.starts_with('.') || SKIP_DIRS.contains(&name)
}

pub(super) fn discover_repo(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> Result<AdapterDiscovery, AdapterError> {
    let (collected, mut exclusions) = collect_blood_files(repo, includes, options.include_tests)?;
    let mut files = Vec::with_capacity(collected.len());
    for (rel, path) in collected {
        let source = fs::read_to_string(&path)
            .map_err(|err| AdapterError::new(format!("blood: failed to read {rel}: {err}")))?;
        files.push(ParsedFile::parse(rel, &source));
    }

    let consts = ConstIndex::collect(&files);
    let mut fns = Vec::new();
    let mut dispatches = Vec::new();
    let mut drafts = Vec::new();
    let mut seen_schema_names = HashSet::new();

    for (file_idx, file) in files.iter().enumerate() {
        fns.extend(scan_functions_and_layers(file_idx, file));
        dispatches.extend(scan_enum_dispatches(file_idx, file));
        for draft in scan_schemas(file) {
            if seen_schema_names.insert(draft.name.clone()) {
                drafts.push(draft);
            }
        }
    }

    let schema_spans: HashMap<String, Citation> = drafts
        .iter()
        .map(|draft| (draft.name.clone(), draft.declaration_span.clone()))
        .collect();
    let known_schemas: HashSet<String> = drafts.iter().map(|draft| draft.name.clone()).collect();

    let mut raw_routes = Vec::new();
    for file_idx in 0..files.len() {
        let (rb_routes, rb_exclusions) =
            scan_router_builder_routes(&files, file_idx, &fns, &consts);
        raw_routes.extend(rb_routes);
        exclusions.extend(rb_exclusions);

        let (api_routes, api_exclusions) = scan_http_api_routes(&files, file_idx, &consts);
        raw_routes.extend(api_routes);
        exclusions.extend(api_exclusions);
    }

    let mut routes = Vec::new();
    let mut seen_routes: HashSet<RouteKey> = HashSet::new();
    for raw in raw_routes {
        if !seen_routes.insert(route_key(raw.method, &raw.path)) {
            continue;
        }
        let resolved = resolve_handler(
            &files,
            &fns,
            &dispatches,
            &schema_spans,
            &known_schemas,
            &raw,
        );
        let mut route = AdapterRoute::new(
            raw.method,
            raw.path,
            Transport::Http,
            raw.operation_citation,
            resolved.citation,
        )
        .with_schema_seeds(resolved.seeds, resolved.seed_unknown)
        .with_path_constraints(raw.path_constraints);
        for (name, span) in resolved.nearby_schema_spans {
            route = route.with_nearby_schema_span(name, span);
        }
        routes.push(route);
    }

    // Deduplicate route exclusions deterministically.
    let mut seen_route_exclusions: HashSet<RouteKey> = HashSet::new();
    let mut deduped_exclusions = Vec::with_capacity(exclusions.len());
    for exclusion in exclusions {
        if exclusion.is_test_code()
            || seen_route_exclusions.insert(route_key(exclusion.method, &exclusion.path))
        {
            deduped_exclusions.push(exclusion);
        }
    }
    deduped_exclusions.sort_by(|left, right| {
        (left.path.as_str(), left.reason.as_str(), left.method.rank()).cmp(&(
            right.path.as_str(),
            right.reason.as_str(),
            right.method.rank(),
        ))
    });

    let mut schemas: Vec<AdapterSchema> = drafts
        .into_iter()
        .map(|draft| {
            let mut schema = AdapterSchema::new(
                draft.name,
                SourceKind::DeterministicStatic,
                draft.declaration_span,
            );
            schema.property_spans = draft.property_spans;
            schema.property_metadata = draft.property_metadata;
            schema
        })
        .collect();
    schemas.sort_by(|left, right| left.name.cmp(&right.name));

    Ok(AdapterDiscovery {
        routes,
        schemas,
        exclusions: deduped_exclusions,
        ..AdapterDiscovery::empty()
    })
}
