//! Bounded repository detection and Python file collection for `aiohttp` and
//! `python-ha`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::adapters::{AdapterError, AdapterExclusion, GlobPattern};

/// Bounds for cheap `detect` repository probing.
const MAX_DETECT_FILES: usize = 256;
const MAX_DETECT_DEPTH: usize = 8;
const MAX_DETECT_FILE_BYTES: u64 = 1_000_000;

/// Directory names skipped by both detection and discovery (hidden names are
/// skipped separately).
const SKIP_DIRS: &[&str] = &["target", "node_modules", "vendor", "__pycache__", ".venv"];

struct DetectBudget {
    files_read: usize,
}

impl DetectBudget {
    fn new() -> Self {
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

#[derive(Default)]
struct DetectFlags {
    saw_ha: bool,
    saw_aiohttp_web: bool,
}

/// Detect a Home Assistant `aiohttp` repository.
pub(crate) fn detect_ha(repo: &Path) -> bool {
    if !repo.is_dir() {
        return false;
    }
    let mut flags = DetectFlags::default();
    let mut budget = DetectBudget::new();
    detect_walk_bounded(repo, 0, &mut budget, &mut flags, true);
    flags.saw_ha
}

/// Detect a generic `aiohttp.web` server repository (excluding Home Assistant
/// repositories, which are owned by `python-ha`).
pub(crate) fn detect_aiohttp(repo: &Path) -> bool {
    if !repo.is_dir() {
        return false;
    }
    let mut flags = DetectFlags::default();
    let mut budget = DetectBudget::new();
    detect_walk_bounded(repo, 0, &mut budget, &mut flags, false);
    !flags.saw_ha && flags.saw_aiohttp_web
}

fn detect_walk_bounded(
    dir: &Path,
    depth: usize,
    budget: &mut DetectBudget,
    flags: &mut DetectFlags,
    stop_on_ha: bool,
) {
    if depth > MAX_DETECT_DEPTH || budget.exhausted() || flags.saw_ha {
        return;
    }
    // The homeassistant package itself is the strongest cheap marker.
    if dir.file_name().is_some_and(|name| name == "homeassistant")
        && dir.join("components").is_dir()
    {
        flags.saw_ha = true;
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if budget.exhausted() || flags.saw_ha {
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
            detect_walk_bounded(&path, depth + 1, budget, flags, stop_on_ha);
            if stop_on_ha && flags.saw_ha {
                return;
            }
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let is_py = path.extension().and_then(|ext| ext.to_str()) == Some("py");
        let is_hint = matches!(name.as_ref(), "setup.cfg" | "pyproject.toml" | "setup.py")
            || (name.starts_with("requirements") && name.ends_with(".txt"));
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
            if content.to_ascii_lowercase().contains("homeassistant") {
                flags.saw_ha = true;
                return;
            }
        } else {
            let uses_ha = py_uses_homeassistant(&content);
            let uses_aiohttp = py_uses_aiohttp(&content);
            if uses_ha && uses_aiohttp {
                flags.saw_ha = true;
                return;
            }
            if !stop_on_ha && py_uses_aiohttp_web(&content) {
                flags.saw_aiohttp_web = true;
            }
        }
    }
}

pub(crate) fn should_skip_name(name: &str) -> bool {
    name.starts_with('.') || SKIP_DIRS.contains(&name)
}

pub(crate) fn py_uses_homeassistant(content: &str) -> bool {
    py_imports_module(content, "homeassistant")
}

pub(crate) fn py_uses_aiohttp(content: &str) -> bool {
    py_imports_module(content, "aiohttp")
}

/// Whether `content` imports `aiohttp.web` server primitives rather than only
/// using `aiohttp` as an HTTP client.
pub(crate) fn py_uses_aiohttp_web(content: &str) -> bool {
    if !py_uses_aiohttp(content) {
        return false;
    }
    content.lines().any(|line| {
        let code = line.split('#').next().unwrap_or("").trim();
        if let Some(rest) = code.strip_prefix("from ") {
            if rest.starts_with("aiohttp.web") {
                return true;
            }
            if let Some(after) = rest.strip_prefix("aiohttp import ") {
                return after
                    .split(',')
                    .map(|part| part.split(" as ").next().unwrap_or("").trim())
                    .any(|name| name == "web");
            }
        } else if let Some(rest) = code.strip_prefix("import ") {
            return rest
                .split(',')
                .map(|part| part.split(" as ").next().unwrap_or("").trim())
                .any(|name| name == "aiohttp.web");
        }
        false
    }) || content.contains("web.Application(")
        || content.contains("web.RouteTableDef(")
        || content.contains("(web.View)")
        || content.contains("aiohttp.web.")
}

/// Whether `content` has an `import <module>` / `from <module>...` line.
pub(crate) fn py_imports_module(content: &str, module: &str) -> bool {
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

pub(crate) type CollectedPyFiles = (Vec<(String, PathBuf)>, Vec<AdapterExclusion>);

pub(crate) fn collect_py_files(
    repo: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
    adapter_label: &str,
) -> Result<CollectedPyFiles, AdapterError> {
    let mut out = Vec::new();
    let mut exclusions = Vec::new();
    walk_repo(
        repo,
        repo,
        includes,
        include_tests,
        adapter_label,
        &mut out,
        &mut exclusions,
    )?;
    out.sort_by(|left, right| left.0.cmp(&right.0));
    exclusions.sort_by(|left, right| left.path.cmp(&right.path));
    Ok((out, exclusions))
}

/// Whether a repo-relative Python path is test code: under a `tests/`
/// directory, or a `test_*.py`, `*_test.py`, or `conftest.py` file.
pub(crate) fn is_python_test_path(rel: &str) -> bool {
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

fn walk_repo(
    repo: &Path,
    dir: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
    adapter_label: &str,
    out: &mut Vec<(String, PathBuf)>,
    exclusions: &mut Vec<AdapterExclusion>,
) -> Result<(), AdapterError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        AdapterError::new(format!(
            "{adapter_label}: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "{adapter_label}: failed to read directory entry in {}: {err}",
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
                "{adapter_label}: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_repo(
                repo,
                &path,
                includes,
                include_tests,
                adapter_label,
                out,
                exclusions,
            )?;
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
