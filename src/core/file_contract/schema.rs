//! Concrete serde-serializable file-format contract types (issue #223).

use std::collections::BTreeSet;
use std::path::{Component, Path};

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::model::{ModelFileFormatKind, ModelNormalizePolicy};
use crate::core::fragment::Citation;
use crate::io::pointer::unescape_token;

/// Current schema version for concrete [`FileContractDoc`] documents.
pub const FILE_CONTRACT_VERSION: &str = "1.0";

/// Supported file artifact formats for golden and structured contract checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileFormatKind {
    /// JSON document.
    Json,
    /// YAML document.
    Yaml,
    /// TOML document.
    Toml,
    /// SubRip subtitle cues (`.srt`).
    Srt,
    /// WebVTT subtitle cues (`.vtt`).
    Vtt,
    /// Line-oriented wire text.
    WireText,
    /// Opaque raw byte payload.
    RawBytes,
}

impl FileFormatKind {
    /// Stable snake_case wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
            Self::Srt => "srt",
            Self::Vtt => "vtt",
            Self::WireText => "wire_text",
            Self::RawBytes => "raw_bytes",
        }
    }

    /// Map to the abstract Lean-mirrored format enum.
    #[must_use]
    pub const fn to_model(self) -> ModelFileFormatKind {
        match self {
            Self::Json => ModelFileFormatKind::Json,
            Self::Yaml => ModelFileFormatKind::Yaml,
            Self::Toml => ModelFileFormatKind::Toml,
            Self::Srt => ModelFileFormatKind::Srt,
            Self::Vtt => ModelFileFormatKind::Vtt,
            Self::WireText => ModelFileFormatKind::WireText,
            Self::RawBytes => ModelFileFormatKind::RawBytes,
        }
    }

    /// Whether this format is structured (supports JSON Schema & JSON Pointers).
    #[must_use]
    pub const fn is_structured(self) -> bool {
        matches!(self, Self::Json | Self::Yaml | Self::Toml)
    }

    /// Whether this format is a subtitle cue format (`.srt` / `.vtt`).
    #[must_use]
    pub const fn is_caption(self) -> bool {
        matches!(self, Self::Srt | Self::Vtt)
    }

    /// Infer a format from a file extension (case-insensitive).
    #[must_use]
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "json" => Some(Self::Json),
            "yaml" | "yml" => Some(Self::Yaml),
            "toml" => Some(Self::Toml),
            "srt" => Some(Self::Srt),
            "vtt" => Some(Self::Vtt),
            "golden" | "txt" | "wire" => Some(Self::WireText),
            _ => None,
        }
    }
}

/// Deterministic normalization policy applied before comparing file artifacts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizePolicy {
    /// Sort structured object keys canonically before comparison.
    #[serde(default = "default_true")]
    pub sort_keys: bool,
    /// Normalize `\r\n` / `\r` line endings to `\n`.
    #[serde(default = "default_true")]
    pub normalize_newlines: bool,
    /// Trim trailing horizontal whitespace on each line.
    #[serde(default = "default_true")]
    pub trim_trailing_whitespace: bool,
    /// Strip a leading UTF-8 BOM if present.
    #[serde(default = "default_true")]
    pub strip_bom: bool,
    /// RFC 6901 JSON pointers ignored during structured comparison.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore_pointers: Vec<String>,
    /// Allowed per-endpoint subtitle timestamp drift in milliseconds.
    #[serde(default)]
    pub timestamp_tolerance_ms: u64,
    /// Regex patterns replaced with `<REDACTED>` for line-oriented `WireText`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redact_patterns: Vec<String>,
}

const fn default_true() -> bool {
    true
}

impl Default for NormalizePolicy {
    fn default() -> Self {
        Self {
            sort_keys: true,
            normalize_newlines: true,
            trim_trailing_whitespace: true,
            strip_bom: true,
            ignore_pointers: Vec::new(),
            timestamp_tolerance_ms: 0,
            redact_patterns: Vec::new(),
        }
    }
}

impl NormalizePolicy {
    /// Map to the abstract Lean-mirrored policy, hashing `ignore_pointers` via
    /// the caller-provided stable identity function.
    #[must_use]
    pub fn to_model(&self, id_fn: impl Fn(&str) -> u64) -> ModelNormalizePolicy {
        ModelNormalizePolicy {
            sort_keys: self.sort_keys,
            normalize_newlines: self.normalize_newlines,
            trim_trailing_whitespace: self.trim_trailing_whitespace,
            strip_bom: self.strip_bom,
            ignore_path_ids: self.ignore_pointers.iter().map(|p| id_fn(p)).collect(),
            timestamp_tolerance_ms: self.timestamp_tolerance_ms,
        }
    }

    /// Validate `ignore_pointers` (valid RFC 6901) and `redact_patterns` (valid regex).
    pub fn validate(&self, context: &str) -> Result<(), String> {
        for (i, ptr) in self.ignore_pointers.iter().enumerate() {
            validate_json_pointer(ptr).map_err(|reason| {
                format!(
                    "{context}.normalize.ignore_pointers[{i}] invalid pointer {ptr:?}: {reason}"
                )
            })?;
        }
        for (i, pat) in self.redact_patterns.iter().enumerate() {
            Regex::new(pat).map_err(|err| {
                format!("{context}.normalize.redact_patterns[{i}] invalid regex {pat:?}: {err}")
            })?;
        }
        Ok(())
    }
}

/// Validate RFC 6901 JSON Pointer syntax (empty string or leading `/` with valid `~0`/`~1` escapes).
pub(crate) fn validate_json_pointer(pointer: &str) -> Result<(), String> {
    if pointer.is_empty() {
        return Ok(());
    }
    let Some(rest) = pointer.strip_prefix('/') else {
        return Err("non-empty JSON Pointer must start with '/'".to_owned());
    };
    for token in rest.split('/') {
        unescape_token(token).map_err(|err| err.to_string())?;
    }
    Ok(())
}

/// Validate that a relative file path pattern does not escape a root directory.
pub(crate) fn validate_relative_path(raw: &str, label: &str) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    if raw.contains('\0') {
        return Err(format!("{label} must not contain NUL bytes"));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(format!("{label} must be relative, got {raw:?}"));
    }
    for comp in path.components() {
        match comp {
            Component::ParentDir => {
                return Err(format!("{label} must not contain '..': {raw:?}"));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!("{label} must be relative, got {raw:?}"));
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    Ok(())
}

/// Specification of one structured or golden file artifact in a contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileArtifactDoc {
    /// Stable artifact identifier unique within the contract.
    pub id: String,
    /// Repo/output-relative path or glob pattern matching this artifact.
    pub path_pattern: String,
    /// Declared file format.
    pub format: FileFormatKind,
    /// Normalization policy applied before comparing contents.
    #[serde(default)]
    pub normalize: NormalizePolicy,
    /// Optional inline JSON Schema subset validating structured contents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<serde_json::Value>,
    /// Optional path to a committed golden snapshot fixture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub golden_path: Option<String>,
    /// Required structured field names or JSON pointers declared for this artifact.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_fields: Vec<String>,
    /// Optional CLI command that emits this artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_command: Option<String>,
    /// Source / golden-fixture `file:line` citations proving this artifact contract.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<Citation>,
}

impl FileArtifactDoc {
    /// Validate this artifact declaration.
    pub fn validate(&self, index: usize) -> Result<(), String> {
        let ctx = format!("artifacts[{index}]");
        if self.id.trim().is_empty() {
            return Err(format!("{ctx}.id must not be empty"));
        }
        validate_relative_path(&self.path_pattern, &format!("{ctx}.path_pattern"))?;
        self.normalize.validate(&ctx)?;
        if let Some(golden) = &self.golden_path {
            validate_relative_path(golden, &format!("{ctx}.golden_path"))?;
        }
        if let Some(schema) = &self.schema
            && !schema.is_object()
        {
            return Err(format!("{ctx}.schema must be a JSON object"));
        }
        for (f_idx, field) in self.required_fields.iter().enumerate() {
            if field.trim().is_empty() {
                return Err(format!("{ctx}.required_fields[{f_idx}] must not be empty"));
            }
        }
        if let Some(cmd) = &self.cli_command
            && cmd.trim().is_empty()
        {
            return Err(format!("{ctx}.cli_command must not be empty when present"));
        }
        for (c_idx, citation) in self.citations.iter().enumerate() {
            citation
                .validate_at(&format!("{ctx}.citations[{c_idx}]"))
                .map_err(|err| err.to_string())?;
        }
        Ok(())
    }
}

/// Top-level concrete file-format contract document (`"1.0"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileContractDoc {
    /// Contract document format version (expected [`FILE_CONTRACT_VERSION`]).
    #[serde(default = "default_version")]
    pub version: String,
    /// Human-readable contract name (typically the repo or subsystem name).
    pub name: String,
    /// Declared file artifacts.
    #[serde(default)]
    pub artifacts: Vec<FileArtifactDoc>,
}

fn default_version() -> String {
    FILE_CONTRACT_VERSION.to_owned()
}

impl FileContractDoc {
    /// Validate top-level metadata and all declared artifacts.
    pub fn validate(&self) -> Result<(), String> {
        if self.version.trim().is_empty() {
            return Err("version must not be empty".to_owned());
        }
        if self.version != FILE_CONTRACT_VERSION {
            return Err(format!(
                "unsupported file contract version {:?}; expected {:?}",
                self.version, FILE_CONTRACT_VERSION
            ));
        }
        if self.name.trim().is_empty() {
            return Err("name must not be empty".to_owned());
        }
        let mut seen = BTreeSet::new();
        for (index, artifact) in self.artifacts.iter().enumerate() {
            artifact.validate(index)?;
            if !seen.insert(artifact.id.as_str()) {
                return Err(format!("duplicate artifact id {:?}", artifact.id));
            }
        }
        Ok(())
    }

    /// Look up an artifact by its stable ID.
    #[must_use]
    pub fn find_artifact(&self, id: &str) -> Option<&FileArtifactDoc> {
        self.artifacts.iter().find(|a| a.id == id)
    }
}
