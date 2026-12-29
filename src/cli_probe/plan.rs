//! TOML probe plan schema, parsing, and validation for differential CLI
//! probing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::CliProbeError;

/// Default per-step execution timeout in milliseconds.
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;

/// Comparison mode applied to captured stdout or stderr bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputCompareMode {
    /// Raw byte-for-byte equality.
    #[default]
    Exact,
    /// Parse both streams as JSON and compare with recursively sorted object
    /// keys. Non-JSON output fails comparison.
    CanonicalJson,
    /// Do not compare this stream.
    Ignore,
}

/// Top-level TOML differential CLI probe plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliProbePlan {
    /// Optional per-step execution timeout in milliseconds. Defaults to
    /// [`DEFAULT_TIMEOUT_MS`] when omitted; `0` is rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Ordered list of probe steps (`[[step]]`).
    #[serde(rename = "step", default)]
    pub steps: Vec<CliProbeStep>,
    /// Directory containing the loaded plan file, when parsed via
    /// [`load_cli_probe_plan`].
    #[serde(skip)]
    pub base_dir: Option<PathBuf>,
}

impl CliProbePlan {
    /// Effective per-step timeout in milliseconds.
    #[must_use]
    pub fn effective_timeout_ms(&self) -> u64 {
        self.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS)
    }

    /// Validate structural invariants and resolve relative `fixture_dir`
    /// paths against `base_dir` (rejecting traversal or escaping symlinks).
    ///
    /// # Errors
    ///
    /// Returns [`CliProbeError::InvalidPlan`] when `timeout_ms == Some(0)`, a
    /// step ID is empty or duplicated, or an `output_files` entry is invalid;
    /// returns [`CliProbeError::UnsafePath`] when a relative `fixture_dir`
    /// traverses or resolves outside its allowed root; returns
    /// [`CliProbeError::Io`] when a referenced `fixture_dir` cannot be read.
    pub fn validate_and_resolve(mut self, base_dir: Option<&Path>) -> Result<Self, CliProbeError> {
        if self.timeout_ms == Some(0) {
            return Err(CliProbeError::InvalidPlan(
                "timeout_ms must be greater than 0".to_owned(),
            ));
        }

        let allowed_root = match base_dir {
            Some(dir) => Some(fs::canonicalize(dir).map_err(|source| CliProbeError::Io {
                path: dir.to_path_buf(),
                source,
            })?),
            None => None,
        };

        let mut seen_ids = BTreeSet::new();
        for step in &mut self.steps {
            if step.id.trim().is_empty() {
                return Err(CliProbeError::InvalidPlan(
                    "step id must not be empty".to_owned(),
                ));
            }
            if !seen_ids.insert(step.id.clone()) {
                return Err(CliProbeError::InvalidPlan(format!(
                    "duplicate step id {:?}",
                    step.id
                )));
            }

            for output_rel in &step.output_files {
                validate_relative_subpath(output_rel, &step.id)?;
            }

            if let Some(fixture) = step.fixture_dir.take() {
                let resolved = resolve_fixture_dir(&fixture, base_dir, allowed_root.as_deref())?;
                step.fixture_dir = Some(resolved);
            }
        }

        self.base_dir = base_dir.map(Path::to_path_buf);
        Ok(self)
    }
}

/// One declarative step in a [`CliProbePlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliProbeStep {
    /// Unique non-empty step identifier.
    pub id: String,
    /// Logical command path in the CLI contract (used for reporting and
    /// evidence reconciliation, not prepended to `args`).
    #[serde(default)]
    pub command_path: Vec<String>,
    /// Exact argument vector passed to both target binaries.
    #[serde(default)]
    pub args: Vec<String>,
    /// Optional UTF-8 data written to the child process's stdin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,
    /// Additional environment variables applied to both target invocations.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Optional fixture directory copied into each isolated working directory
    /// before execution. Relative paths resolve against the plan file's
    /// directory and may not escape it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixture_dir: Option<PathBuf>,
    /// Comparison mode for stdout (defaults to [`OutputCompareMode::Exact`]).
    #[serde(default)]
    pub stdout_mode: OutputCompareMode,
    /// Comparison mode for stderr (defaults to [`OutputCompareMode::Exact`]).
    #[serde(default)]
    pub stderr_mode: OutputCompareMode,
    /// Whether to compare files in the isolated working directory after
    /// execution. Defaults to `true` when `fixture_dir` is set or
    /// `output_files` is non-empty, and `false` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_files: Option<bool>,
    /// Explicit list of relative output file paths to compare. When non-empty
    /// (and file comparison is enabled), only these paths are captured and
    /// diffed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_files: Vec<String>,
    /// Optional expected exit code required on both original and ported runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_exit: Option<i32>,
}

impl CliProbeStep {
    /// Whether working-directory output files should be captured and compared
    /// for this step.
    #[must_use]
    pub fn should_compare_files(&self) -> bool {
        self.compare_files
            .unwrap_or(self.fixture_dir.is_some() || !self.output_files.is_empty())
    }
}

/// Load, parse, validate, and resolve a TOML [`CliProbePlan`] from disk.
///
/// Relative `fixture_dir` entries are resolved relative to the parent
/// directory of `path` and rejected if they traverse or resolve outside it.
///
/// # Errors
///
/// Returns [`CliProbeError`] if the file cannot be read, contains invalid
/// TOML, or fails validation.
pub fn load_cli_probe_plan(path: &Path) -> Result<CliProbePlan, CliProbeError> {
    let text = fs::read_to_string(path).map_err(|source| CliProbeError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let base_dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    parse_cli_probe_plan_inner(&text, Some(path), Some(base_dir))
}

/// Parse and validate a TOML [`CliProbePlan`] from an in-memory string.
///
/// When `base_dir` is `Some`, relative `fixture_dir` entries are resolved
/// against it and rejected if they escape it. When `base_dir` is `None`,
/// relative `fixture_dir` entries containing `..` are rejected.
///
/// # Errors
///
/// Returns [`CliProbeError`] if the TOML is malformed or fails validation.
pub fn parse_cli_probe_plan(
    toml_text: &str,
    base_dir: Option<&Path>,
) -> Result<CliProbePlan, CliProbeError> {
    parse_cli_probe_plan_inner(toml_text, None, base_dir)
}

fn parse_cli_probe_plan_inner(
    toml_text: &str,
    plan_path: Option<&Path>,
    base_dir: Option<&Path>,
) -> Result<CliProbePlan, CliProbeError> {
    let plan: CliProbePlan = toml::from_str(toml_text).map_err(|err| CliProbeError::ParsePlan {
        path: plan_path.map(Path::to_path_buf),
        message: err.to_string(),
    })?;
    plan.validate_and_resolve(base_dir)
}

/// Ensure a relative path specification (such as an `output_files` entry) is
/// non-empty, relative, and contains no parent-directory traversal or null
/// bytes.
pub(crate) fn validate_relative_subpath(raw: &str, step_id: &str) -> Result<(), CliProbeError> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(CliProbeError::InvalidPlan(format!(
            "step {step_id:?}: output_files entry must be a non-empty relative path"
        )));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(CliProbeError::UnsafePath {
            path: path.to_path_buf(),
            reason: format!("step {step_id:?}: output_files entry must be relative"),
        });
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CliProbeError::UnsafePath {
                    path: path.to_path_buf(),
                    reason: format!(
                        "step {step_id:?}: output_files entry must not traverse outside the working directory"
                    ),
                });
            }
        }
    }
    if !has_normal {
        return Err(CliProbeError::InvalidPlan(format!(
            "step {step_id:?}: output_files entry {raw:?} must name a file"
        )));
    }
    Ok(())
}

fn resolve_fixture_dir(
    fixture: &Path,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
) -> Result<PathBuf, CliProbeError> {
    let candidate = if fixture.is_absolute() {
        fixture.to_path_buf()
    } else {
        if fixture
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(CliProbeError::UnsafePath {
                path: fixture.to_path_buf(),
                reason: "relative fixture_dir must not contain '..'".to_owned(),
            });
        }
        match base_dir {
            Some(dir) => dir.join(fixture),
            None => fixture.to_path_buf(),
        }
    };

    let canonical = fs::canonicalize(&candidate).map_err(|source| CliProbeError::Io {
        path: candidate.clone(),
        source,
    })?;

    if !fixture.is_absolute()
        && let Some(root) = allowed_root
        && !canonical.starts_with(root)
    {
        return Err(CliProbeError::UnsafePath {
            path: fixture.to_path_buf(),
            reason: format!(
                "relative fixture_dir resolves outside allowed root {}",
                root.display()
            ),
        });
    }

    let meta = fs::metadata(&canonical).map_err(|source| CliProbeError::Io {
        path: canonical.clone(),
        source,
    })?;
    if !meta.is_dir() {
        return Err(CliProbeError::InvalidPlan(format!(
            "fixture_dir {} is not a directory",
            fixture.display()
        )));
    }

    Ok(canonical)
}
