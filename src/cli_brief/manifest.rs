//! Versioned manifest and error types for CLI port brief bundles.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::{fmt, fs};

use serde::{Deserialize, Serialize};

use crate::io::bundle_dir::BundleDirError;

/// Current CLI port brief bundle schema version.
pub const CLI_BRIEF_VERSION: &str = "1.0";

/// Relative filename of the manifest within a CLI port brief bundle.
pub const CLI_MANIFEST_FILENAME: &str = "manifest.json";

/// Relative filename of the index README within a CLI port brief bundle.
pub const CLI_INDEX_FILENAME: &str = "README.md";

/// Relative filename of the combined probe plan template within a bundle.
pub const CLI_PROBE_TEMPLATE_FILENAME: &str = "probe-plan-template.toml";

/// Directory inside a bundle holding per-command `.json` and `.md` briefs.
pub const CLI_COMMANDS_DIR: &str = "commands";

/// One generated command brief entry listed in [`CliBriefManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliBriefEntry {
    /// Command path segments (empty slice for the root command).
    pub command_path: Vec<String>,
    /// Deterministic filename stem (unique within the bundle).
    pub slug: String,
    /// Relative path to the command's JSON brief.
    pub json_path: String,
    /// Relative path to the command's Markdown brief.
    pub markdown_path: String,
}

/// Deterministic `manifest.json` for a CLI port brief bundle.
///
/// Its `command_paths` list is sorted lexicographically and can be passed
/// directly as the `scope` argument to
/// [`crate::core::cli_contract::cli_doc_port_gate_from_docs`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliBriefManifest {
    /// Bundle format version (`"1.0"`).
    pub brief_version: String,
    /// Name of the source CLI contract.
    pub contract_name: String,
    /// Lowercase hex SHA-256 of the scoped contract's canonical fingerprint.
    pub fingerprint_sha256: String,
    /// Deterministically sorted command paths included in this bundle.
    pub command_paths: Vec<Vec<String>>,
    /// Per-command relative file paths in the same order as `command_paths`.
    pub briefs: Vec<CliBriefEntry>,
    /// Relative path to the bundle index README.
    pub index_markdown: String,
    /// Relative path to the combined TOML probe plan template.
    pub probe_plan_template: String,
}

impl CliBriefManifest {
    /// Read and validate `manifest.json` from a CLI port brief bundle directory.
    ///
    /// # Errors
    ///
    /// Returns [`CliBriefError::Manifest`] if the file is missing, malformed,
    /// or violates version, ordering, uniqueness, or path-safety invariants.
    pub fn read(dir: &Path) -> Result<Self, CliBriefError> {
        let path = dir.join(CLI_MANIFEST_FILENAME);
        let bytes = fs::read(&path).map_err(|err| CliBriefError::Manifest {
            path: path.clone(),
            message: err.to_string(),
        })?;
        let manifest: Self =
            serde_json::from_slice(&bytes).map_err(|err| CliBriefError::Manifest {
                path: path.clone(),
                message: err.to_string(),
            })?;
        manifest.validate(&path)?;
        Ok(manifest)
    }

    /// Validate manifest invariants relied upon by `--briefs` gate scoping.
    ///
    /// # Errors
    ///
    /// Returns [`CliBriefError::Manifest`] on any schema or safety violation.
    pub fn validate(&self, path: &Path) -> Result<(), CliBriefError> {
        let invalid = |message: String| CliBriefError::Manifest {
            path: path.to_path_buf(),
            message,
        };
        if self.brief_version != CLI_BRIEF_VERSION {
            return Err(invalid(format!(
                "unsupported brief_version {:?}; expected {CLI_BRIEF_VERSION:?}",
                self.brief_version
            )));
        }
        if self.contract_name.trim().is_empty() {
            return Err(invalid("contract_name must not be empty".to_owned()));
        }
        if self.fingerprint_sha256.len() != 64
            || !self
                .fingerprint_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid(
                "fingerprint_sha256 must be a 64-character hexadecimal digest".to_owned(),
            ));
        }
        if self.command_paths.is_empty() {
            return Err(invalid("command_paths scope must not be empty".to_owned()));
        }
        if self.briefs.len() != self.command_paths.len() {
            return Err(invalid(format!(
                "briefs length ({}) must match command_paths length ({})",
                self.briefs.len(),
                self.command_paths.len()
            )));
        }
        if !is_safe_relative_path(&self.index_markdown) {
            return Err(invalid(format!(
                "unsafe index_markdown path {:?}",
                self.index_markdown
            )));
        }
        if !is_safe_relative_path(&self.probe_plan_template) {
            return Err(invalid(format!(
                "unsafe probe_plan_template path {:?}",
                self.probe_plan_template
            )));
        }

        let mut previous: Option<&Vec<String>> = None;
        let mut slugs = BTreeSet::new();
        for (cmd_path, entry) in self.command_paths.iter().zip(&self.briefs) {
            if previous.is_some_and(|prev| prev >= cmd_path) {
                return Err(invalid(
                    "command_paths must be unique and sorted lexicographically".to_owned(),
                ));
            }
            if &entry.command_path != cmd_path {
                return Err(invalid(format!(
                    "brief entry command_path {:?} does not match command_paths entry {:?}",
                    entry.command_path, cmd_path
                )));
            }
            if !is_valid_slug(&entry.slug) || !slugs.insert(entry.slug.as_str()) {
                return Err(invalid(format!(
                    "brief for {:?} has an empty, invalid, or duplicate slug {:?}",
                    cmd_path, entry.slug
                )));
            }
            if !is_safe_relative_path(&entry.json_path) {
                return Err(invalid(format!("unsafe json_path {:?}", entry.json_path)));
            }
            if !is_safe_relative_path(&entry.markdown_path) {
                return Err(invalid(format!(
                    "unsafe markdown_path {:?}",
                    entry.markdown_path
                )));
            }
            previous = Some(cmd_path);
        }
        Ok(())
    }
}

/// Deterministic filename stem for a command path.
#[must_use]
pub fn command_slug(path: &[String]) -> String {
    if path.is_empty() {
        return "root".to_owned();
    }
    let mut parts = Vec::with_capacity(path.len());
    for segment in path {
        let mut part = String::new();
        let mut last_dash = false;
        for ch in segment.chars() {
            if ch.is_ascii_alphanumeric() {
                part.push(ch.to_ascii_lowercase());
                last_dash = false;
            } else if !last_dash && !part.is_empty() {
                part.push('-');
                last_dash = true;
            }
        }
        while part.ends_with('-') {
            part.pop();
        }
        if !part.is_empty() {
            parts.push(part);
        }
    }
    if parts.is_empty() {
        "command".to_owned()
    } else {
        parts.join("-")
    }
}

fn is_valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_safe_relative_path(raw: &str) -> bool {
    if raw.is_empty() || raw.contains('\\') {
        return false;
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return false;
    }
    path.components()
        .all(|comp| matches!(comp, Component::Normal(_)))
}

/// Errors produced while generating, writing, or reading CLI port briefs.
#[derive(Debug)]
pub enum CliBriefError {
    /// Failed to read or parse the contract document.
    Contract { path: PathBuf, message: String },
    /// Contract document failed validation.
    InvalidContract(String),
    /// A command selector matched no command in the contract.
    UnknownSelector {
        selector: String,
        available: Vec<String>,
    },
    /// No commands were available or selected.
    EmptySelection,
    /// Manifest file is missing or invalid.
    Manifest { path: PathBuf, message: String },
    /// Bundle output directory refused or failed to write.
    Output(BundleDirError),
    /// Serialization error.
    Json(serde_json::Error),
    /// Filesystem error.
    Io(std::io::Error),
}

impl CliBriefError {
    /// Stable snake_case CLI error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Contract { .. } | Self::InvalidContract(_) => "invalid_contract",
            Self::UnknownSelector { .. } => "invalid_selector",
            Self::EmptySelection => "empty_selection",
            Self::Manifest { .. } => "invalid_briefs",
            Self::Output(BundleDirError::Output { .. }) => "output_exists",
            Self::Output(BundleDirError::Io(_)) | Self::Io(_) => "io_error",
            Self::Json(_) => "json_error",
        }
    }
}

impl fmt::Display for CliBriefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Contract { path, message } => {
                write!(
                    f,
                    "failed to load CLI contract {}: {message}",
                    path.display()
                )
            }
            Self::InvalidContract(message) => write!(f, "invalid CLI contract: {message}"),
            Self::UnknownSelector {
                selector,
                available,
            } => write!(
                f,
                "unknown command selector {selector:?}; available commands: {}",
                available.join(", ")
            ),
            Self::EmptySelection => f.write_str("no commands selected for CLI port briefs"),
            Self::Manifest { path, message } => {
                write!(
                    f,
                    "invalid CLI port brief manifest at {}: {message}",
                    path.display()
                )
            }
            Self::Output(err) => write!(f, "{err}"),
            Self::Json(err) => write!(f, "JSON serialization error: {err}"),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for CliBriefError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Output(err) => Some(err),
            Self::Json(err) => Some(err),
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<BundleDirError> for CliBriefError {
    fn from(value: BundleDirError) -> Self {
        Self::Output(value)
    }
}

impl From<serde_json::Error> for CliBriefError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl From<std::io::Error> for CliBriefError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
