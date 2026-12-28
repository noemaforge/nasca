//! FastAPI detection, repository file collection, and citation helpers.

use super::*;

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

pub(super) struct DetectBudget {
    pub(super) files_read: usize,
}

impl DetectBudget {
    pub(super) fn new() -> Self {
        Self { files_read: 0 }
    }

    pub(super) fn exhausted(&self) -> bool {
        self.files_read >= MAX_DETECT_FILES
    }

    pub(super) fn consume(&mut self) -> bool {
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

pub(super) fn detect_walk_bounded(dir: &Path, depth: usize, budget: &mut DetectBudget) -> bool {
    if depth > MAX_DETECT_DEPTH || budget.exhausted() {
        return false;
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
        if should_skip_name(&name) {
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
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let is_py = path.extension().and_then(|ext| ext.to_str()) == Some("py");
        let is_hint = matches!(
            name.as_ref(),
            "pyproject.toml" | "setup.py" | "setup.cfg" | "Pipfile" | "poetry.lock"
        ) || (name.starts_with("requirements") && name.ends_with(".txt"));
        if !is_py && !is_hint {
            continue;
        }
        let within_size = fs::metadata(&path)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
        if !within_size || !budget.consume() {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if is_hint {
            if content.to_ascii_lowercase().contains("fastapi") {
                return true;
            }
        } else if py_imports_module(&content, "fastapi") || py_mentions_fastapi_decorators(&content)
        {
            return true;
        }
    }
    false
}

pub(super) fn should_skip_name(name: &str) -> bool {
    name.starts_with('.') || SKIP_DIRS.contains(&name)
}

/// Whether `content` has an `import <module>` / `from <module>...` line.
pub(super) fn py_imports_module(content: &str, module: &str) -> bool {
    content.lines().any(|line| {
        let line = line.split('#').next().unwrap_or("").trim();
        let rest = if let Some(rest) = line.strip_prefix("import ") {
            rest
        } else if let Some(rest) = line.strip_prefix("from ") {
            rest
        } else {
            return false;
        };
        rest.split(|ch: char| ch == ',' || ch.is_whitespace())
            .filter(|part| !part.is_empty())
            .any(|part| part == module || part.starts_with(&format!("{module}.")))
    })
}

/// Whether `content` looks like FastAPI route code even without an import
/// (for example a router module that imports only from a local package).
pub(super) fn py_mentions_fastapi_decorators(content: &str) -> bool {
    if content.contains("APIRouter(") || content.contains("include_router(") {
        return true;
    }
    content.lines().any(|line| {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix('@') else {
            return false;
        };
        let end = rest
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '.'))
            .unwrap_or(rest.len());
        let callee = &rest[..end];
        let Some((owner, method)) = callee.rsplit_once('.') else {
            return false;
        };
        let owner_last = owner.rsplit('.').next().unwrap_or(owner);
        let fastapi_owner = owner_last == "app"
            || owner_last == "api"
            || owner_last == "router"
            || owner_last.ends_with("router")
            || owner_last.ends_with("_api");
        fastapi_owner
            && matches!(
                method,
                "get"
                    | "post"
                    | "put"
                    | "patch"
                    | "delete"
                    | "head"
                    | "options"
                    | "api_route"
                    | "websocket"
            )
    })
}

// ---------------------------------------------------------------------------
// Repository scanning
// ---------------------------------------------------------------------------

pub(super) type CollectedPyFiles = (Vec<(String, PathBuf)>, Vec<AdapterExclusion>);

pub(super) fn collect_py_files(
    repo: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
) -> Result<CollectedPyFiles, AdapterError> {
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
    out.sort_by(|left, right| left.0.cmp(&right.0));
    exclusions.sort_by(|left, right| left.path.cmp(&right.path));
    Ok((out, exclusions))
}

/// Whether a repo-relative Python path is test code: under a `tests/`
/// directory, or a `test_*.py`, `*_test.py`, or `conftest.py` file.
pub(super) fn is_python_test_path(rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    let Some((file_name, directories)) = segments.split_last() else {
        return false;
    };
    if directories.contains(&"tests") {
        return true;
    }
    (*file_name).ends_with(".py")
        && ((*file_name).starts_with("test_")
            || (*file_name).ends_with("_test.py")
            || *file_name == "conftest.py")
}

pub(super) fn walk_repo(
    repo: &Path,
    dir: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
    out: &mut Vec<(String, PathBuf)>,
    exclusions: &mut Vec<AdapterExclusion>,
) -> Result<(), AdapterError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        AdapterError::new(format!(
            "fastapi: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "fastapi: failed to read directory entry in {}: {err}",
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
                "fastapi: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_repo(repo, &path, includes, include_tests, out, exclusions)?;
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("py")
        {
            let rel = path
                .strip_prefix(repo)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if includes.is_empty() || includes.iter().any(|glob| glob.matches_path(&rel)) {
                if !include_tests && is_python_test_path(&rel) {
                    exclusions.push(AdapterExclusion::test_code(rel));
                } else {
                    out.push((rel, path));
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Citation helpers
// ---------------------------------------------------------------------------

/// Build a citation for the 0-based inclusive line range `start..=end`,
/// clamping to the file and to the anti-gaming span cap.
pub(super) fn build_citation(lines: &[String], rel: &str, start: usize, end: usize) -> Citation {
    if lines.is_empty() {
        return Citation {
            file: rel.to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: String::new(),
        };
    }
    let last = lines.len() - 1;
    let start = start.min(last);
    let end = end
        .min(start + MAX_SPAN_LINE_DIFF as usize)
        .min(last)
        .max(start);
    Citation {
        file: rel.to_owned(),
        start_line: (start + 1) as u32,
        end_line: (end + 1) as u32,
        snippet: lines[start..=end].join("\n"),
    }
}

pub(super) fn span_fits(start: usize, end: usize) -> bool {
    start.abs_diff(end) <= MAX_SPAN_LINE_DIFF as usize
}
