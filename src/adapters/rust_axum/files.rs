//! Repository detection, Rust file walking, and discovery orchestration.

use super::*;

pub(super) fn discover_repo(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> Result<AdapterDiscovery, AdapterError> {
    let (files, mut exclusions) = collect_rs_files(repo, includes, options.include_tests)?;
    let mut sources: Vec<(String, String)> = Vec::with_capacity(files.len());
    for (rel, path) in files {
        let source = fs::read_to_string(&path)
            .map_err(|err| AdapterError::new(format!("rust-axum: failed to read {rel}: {err}")))?;
        sources.push((rel, source));
    }
    if !options.include_tests {
        let (module_files, module_dirs) = cfg_test_module_targets(repo, &sources);
        let mut kept = Vec::with_capacity(sources.len());
        for (rel, source) in sources {
            let excluded = module_files.contains(&rel)
                || module_dirs.iter().any(|dir| under_repo_dir(&rel, dir));
            if excluded {
                exclusions.push(AdapterExclusion::test_code(rel));
            } else {
                kept.push((rel, source));
            }
        }
        sources = kept;
    }
    let mut scanned = Vec::with_capacity(sources.len());
    for (rel, source) in sources {
        let lines = LineMap::new(&source);
        let (scan_source, skipped_cfg_test) = if options.include_tests {
            (source, false)
        } else {
            let (masked, skipped) = mask_cfg_test_items(&source);
            (masked, skipped)
        };
        if skipped_cfg_test {
            exclusions.push(AdapterExclusion::test_code(rel.clone()));
        }
        let fns = scan_fns(&scan_source, &lines, &rel);
        scanned.push(FileData {
            rel,
            source: scan_source,
            lines,
            fns,
        });
    }

    let fn_index = build_fn_index(&scanned);
    let consts = ConstIndex::collect(&scanned);
    let mut routes = Vec::new();
    let mut seen = HashSet::new();
    let mut seen_exclusions = HashSet::new();
    for exclusion in &exclusions {
        if !exclusion.is_test_code() {
            seen_exclusions.insert(route_key(exclusion.method, &exclusion.path));
        }
    }
    for (file_idx, _) in scanned.iter().enumerate() {
        let scan = scan_route_calls(&scanned, &consts, file_idx);
        for exclusion in scan.exclusions {
            if seen_exclusions.insert(route_key(exclusion.method, &exclusion.path)) {
                exclusions.push(exclusion);
            }
        }
        for call in scan.routes {
            if !seen.insert(route_key(call.method, &call.path)) {
                continue;
            }
            let (transport, handler_citation, seeds, seed_unknown) =
                resolve_handler(&scanned, &fn_index, file_idx, &call);
            routes.push(
                AdapterRoute::new(
                    call.method,
                    call.path,
                    transport,
                    call.operation_citation,
                    handler_citation,
                )
                .with_schema_seeds(seeds, seed_unknown),
            );
        }
    }

    exclusions.sort_by(|left, right| {
        (left.path.as_str(), left.reason.as_str(), left.method.rank()).cmp(&(
            right.path.as_str(),
            right.reason.as_str(),
            right.method.rank(),
        ))
    });

    let mut drafts = Vec::new();
    let mut seen_schemas = HashSet::new();
    for file in &scanned {
        for draft in scan_schema_items(&file.source, &file.lines, &file.rel) {
            if seen_schemas.insert(draft.name.clone()) {
                drafts.push(draft);
            }
        }
    }
    resolve_flattened(&mut drafts);
    let mut schemas: Vec<AdapterSchema> = drafts
        .into_iter()
        .map(SchemaDraft::into_adapter_schema)
        .collect();
    schemas.sort_by(|left, right| left.name.cmp(&right.name));

    Ok(AdapterDiscovery {
        routes,
        schemas,
        exclusions,
        ..AdapterDiscovery::empty()
    })
}

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

struct DetectBudget {
    files_read: usize,
}

impl DetectBudget {
    pub(super) fn new() -> Self {
        Self { files_read: 0 }
    }

    fn exhausted(&self) -> bool {
        self.files_read >= MAX_DETECT_FILES
    }

    fn consume(&mut self) -> bool {
        if self.exhausted() {
            return false;
        }
        self.files_read += 1;
        true
    }
}

pub(super) fn detect_walk(dir: &Path) -> bool {
    detect_walk_bounded(dir, 0, &mut DetectBudget::new())
}

fn detect_walk_bounded(dir: &Path, depth: usize, budget: &mut DetectBudget) -> bool {
    if depth > MAX_DETECT_DEPTH || budget.exhausted() {
        return false;
    }
    let cargo = dir.join("Cargo.toml");
    if cargo.is_file() {
        let within_size = fs::metadata(&cargo)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
        if within_size
            && budget.consume()
            && let Ok(content) = fs::read_to_string(&cargo)
            && cargo_toml_has_axum(&content)
        {
            return true;
        }
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if budget.exhausted() {
            break;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "target" || name == "vendor" || name == "node_modules" {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if detect_walk_bounded(&path, depth + 1, budget) {
                return true;
            }
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("rs")
        {
            let within_size = fs::metadata(&path)
                .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
            if !within_size || !budget.consume() {
                continue;
            }
            if let Ok(content) = fs::read_to_string(&path)
                && rs_uses_axum(&content)
            {
                return true;
            }
        }
    }
    false
}

fn cargo_toml_has_axum(content: &str) -> bool {
    content.lines().any(|line| {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            return false;
        }
        let table = line.trim_start_matches('[').trim_end_matches(']').trim();
        if matches!(
            table,
            "dependencies.axum"
                | "workspace.dependencies.axum"
                | "dev-dependencies.axum"
                | "build-dependencies.axum"
        ) {
            return true;
        }
        let Some((key, _)) = line.split_once('=') else {
            return false;
        };
        let key = key.trim().trim_matches(|ch| ch == '"' || ch == '\'');
        key == "axum" || key.starts_with("axum.")
    })
}

fn rs_uses_axum(content: &str) -> bool {
    rust_imports_axum(content)
        || (contains_code_path(content, &["Router", "new"])
            && contains_code_substring(content, ".route("))
}

fn rust_imports_axum(content: &str) -> bool {
    let bytes = content.as_bytes();
    let mut i = 0usize;
    let mut last_ident: Option<&str> = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(content, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(content, i);
            let ident = &content[i..end];
            if ident == "axum" {
                let after = skip_trivia_until(content, end, bytes.len());
                if content[after..].starts_with("::") || last_ident == Some("use") {
                    return true;
                }
            }
            last_ident = Some(ident);
            i = end;
            continue;
        }
        if !bytes[i].is_ascii_whitespace() {
            last_ident = None;
        }
        i = advance_char(content, i);
    }
    false
}

// ---------------------------------------------------------------------------
// Repository scanning
// ---------------------------------------------------------------------------

type CollectedRsFiles = (Vec<(String, PathBuf)>, Vec<AdapterExclusion>);

fn collect_rs_files(
    repo: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
) -> Result<CollectedRsFiles, AdapterError> {
    let mut out = Vec::new();
    let mut exclusions = Vec::new();
    walk_repo(
        repo,
        repo,
        includes,
        include_tests,
        &mut out,
        &mut exclusions,
    )?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    exclusions.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((out, exclusions))
}

/// Whether a repo-relative Rust source path lives in a test/bench/example
/// directory (`tests/`, `benches/`, `examples/` at any depth).
fn is_rust_test_path(rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    let Some((_, directories)) = segments.split_last() else {
        return false;
    };
    directories
        .iter()
        .any(|segment| matches!(*segment, "tests" | "benches" | "examples"))
}

fn walk_repo(
    repo: &Path,
    dir: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
    out: &mut Vec<(String, PathBuf)>,
    exclusions: &mut Vec<AdapterExclusion>,
) -> Result<(), AdapterError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        AdapterError::new(format!(
            "rust-axum: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "rust-axum: failed to read directory entry in {}: {err}",
                dir.display()
            ))
        })?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "target" || name == "vendor" || name == "node_modules" {
            continue;
        }
        let file_type = entry.file_type().map_err(|err| {
            AdapterError::new(format!(
                "rust-axum: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_repo(repo, &path, includes, include_tests, out, exclusions)?;
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("rs")
        {
            let rel = path
                .strip_prefix(repo)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if includes.is_empty() || includes.iter().any(|glob| glob.matches_path(&rel)) {
                if !include_tests && is_rust_test_path(&rel) {
                    exclusions.push(AdapterExclusion::test_code(rel));
                } else {
                    out.push((rel, path));
                }
            }
        }
    }
    Ok(())
}
