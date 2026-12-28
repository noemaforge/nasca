use crate::app::AppError;
use crate::core::fragment::Citation;
use crate::fingerprint::FINGERPRINT_VERSION;
use crate::io::openapi_emit::PointerEvidence;
use crate::io::pointer::route_pointer;
use crate::io::probe_runner::ProbeError;
use crate::signing::{ManifestSignature, SigningError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{fmt, fs};

/// Port brief bundle format version.
pub const BRIEF_VERSION: u32 = 1;

/// Naming rule repeated in every operation brief.
pub const NAMING_MANDATE: &str = "Preserve operationIds, schema names, and path spellings exactly. A rename is a remove+add under the port gate and requires explicit allowances.";

pub(super) const SCHEMA_REF_PREFIX: &str = "#/components/schemas/";

/// Revision against which a brief bundle was generated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionPin {
    /// Git commit, or an empty string outside a git repository.
    pub commit: String,
    /// SHA-256 of the canonical in-memory OpenAPI YAML.
    pub spec_sha256: String,
    /// Nasca crate version.
    pub nasca_version: String,
    /// Structural fingerprint version.
    pub fingerprint_version: u32,
}

/// One operation entry in `manifest.json`; this list is the port gate scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestOperation {
    /// Uppercase HTTP method.
    pub method: String,
    /// Exact OpenAPI path spelling.
    pub path: String,
    /// `operationId`, when the contract declares one.
    pub operation_id: Option<String>,
    /// Deterministic filename stem.
    pub slug: String,
    /// Canonical operation pointer.
    pub pointer: String,
}

impl ManifestOperation {
    /// `METHOD /path` identity used by the gate.
    #[must_use]
    pub fn key(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

/// Versioned port brief manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefManifest {
    /// Brief bundle format version.
    pub brief_version: u32,
    /// Structural fingerprint version expected by the gate.
    pub fingerprint_version: u32,
    /// Nasca version that generated the bundle.
    pub nasca_version: String,
    /// Source revision commit.
    pub commit: String,
    /// SHA-256 of the source contract's canonical YAML.
    pub spec_sha256: String,
    /// Selected operations in deterministic `(method, path)` order.
    pub operations: Vec<ManifestOperation>,
    /// SHA-256 of every file of the bundle but this one, by path. Empty in
    /// bundles written by Nasca 0.7 and earlier.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, String>,
    /// Signature over the manifest without this member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<ManifestSignature>,
}

impl BriefManifest {
    /// Read and validate a bundle manifest for `--briefs` gate scoping.
    ///
    /// # Errors
    ///
    /// Returns a clear error for a missing/malformed manifest, unsupported
    /// versions, duplicate or unsorted operations, and inconsistent slugs or
    /// pointers.
    pub fn read(dir: &Path) -> Result<Self, BriefError> {
        let path = dir.join("manifest.json");
        let bytes = fs::read(&path).map_err(|err| BriefError::Manifest {
            path: path.clone(),
            message: err.to_string(),
        })?;
        let manifest: Self =
            serde_json::from_slice(&bytes).map_err(|err| BriefError::Manifest {
                path: path.clone(),
                message: err.to_string(),
            })?;
        manifest.validate(&path)?;
        Ok(manifest)
    }

    /// Validate the manifest invariants relied on by the gate.
    pub fn validate(&self, path: &Path) -> Result<(), BriefError> {
        let invalid = |message: String| BriefError::Manifest {
            path: path.to_path_buf(),
            message,
        };
        if self.brief_version != BRIEF_VERSION {
            return Err(invalid(format!(
                "unsupported brief version {}; expected {BRIEF_VERSION}",
                self.brief_version
            )));
        }
        if self.fingerprint_version != FINGERPRINT_VERSION {
            return Err(invalid(format!(
                "unsupported fingerprint version {}; expected {FINGERPRINT_VERSION}",
                self.fingerprint_version
            )));
        }
        if self.nasca_version.trim().is_empty() {
            return Err(invalid("nasca_version must not be empty".to_owned()));
        }
        if self.spec_sha256.len() != 64
            || !self
                .spec_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(invalid(
                "spec_sha256 must be a 64-character hexadecimal digest".to_owned(),
            ));
        }
        if self.operations.is_empty() {
            return Err(invalid("operation scope must not be empty".to_owned()));
        }
        let mut previous: Option<(String, String)> = None;
        let mut slugs = BTreeSet::new();
        for operation in &self.operations {
            let identity = (operation.method.clone(), operation.path.clone());
            if previous
                .as_ref()
                .is_some_and(|previous| *previous >= identity)
            {
                return Err(invalid(
                    "operations must be unique and sorted by method then path".to_owned(),
                ));
            }
            if operation.method.is_empty()
                || operation.method != operation.method.to_ascii_uppercase()
                || !operation.path.starts_with('/')
            {
                return Err(invalid(format!(
                    "invalid operation identity `{} {}`",
                    operation.method, operation.path
                )));
            }
            let expected_pointer = route_pointer(&operation.method, &operation.path);
            if operation.pointer != expected_pointer {
                return Err(invalid(format!(
                    "operation {} has pointer {:?}; expected {expected_pointer:?}",
                    operation.key(),
                    operation.pointer
                )));
            }
            if operation.slug.is_empty()
                || !operation
                    .slug
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                || !slugs.insert(operation.slug.clone())
            {
                return Err(invalid(format!(
                    "operation {} has an empty, invalid, or duplicate slug",
                    operation.key()
                )));
            }
            previous = Some(identity);
        }
        Ok(())
    }
}

/// Verified source excerpt attached to one structural brief element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefSource {
    /// Evidence grade (`static`, `cited`, `observed:N`, ...).
    pub evidence: String,
    /// Display citation (`file:line` or `file:start-end`).
    pub citation: String,
    /// Repository-relative source file.
    pub file: String,
    /// First cited line (1-based).
    pub start_line: u32,
    /// Last cited line (inclusive).
    pub end_line: u32,
    /// Verbatim comment-stripped source snippet from the verified evidence.
    pub snippet: String,
}

impl BriefSource {
    pub(super) fn from_evidence(
        pointer: &str,
        evidence: &PointerEvidence,
    ) -> Result<Self, BriefError> {
        let citation = evidence
            .citation
            .as_ref()
            .ok_or_else(|| BriefError::MissingSource {
                pointer: pointer.to_owned(),
                reason: "verified evidence has no citation".to_owned(),
            })?;
        validate_source_span(pointer, citation)?;
        Ok(Self {
            evidence: evidence.evidence.as_str().to_owned(),
            citation: display_citation(citation),
            file: citation.file.clone(),
            start_line: citation.start_line,
            end_line: citation.end_line,
            snippet: citation.snippet.clone(),
        })
    }
}

pub(super) fn validate_source_span(pointer: &str, citation: &Citation) -> Result<(), BriefError> {
    if citation.start_line == 0
        || citation.end_line < citation.start_line
        || citation.end_line - citation.start_line > 15
        || citation.snippet.is_empty()
    {
        return Err(BriefError::MissingSource {
            pointer: pointer.to_owned(),
            reason: "citation must have a non-empty snippet and a valid span of at most 16 lines"
                .to_owned(),
        });
    }
    Ok(())
}

pub(super) fn display_citation(citation: &Citation) -> String {
    if citation.start_line == citation.end_line {
        format!("{}:{}", citation.file, citation.start_line)
    } else {
        format!(
            "{}:{}-{}",
            citation.file, citation.start_line, citation.end_line
        )
    }
}

/// Brief generation or manifest validation failure.
#[derive(Debug)]
pub enum BriefError {
    /// Workspace/application failure.
    App(AppError),
    /// In-memory canonical OpenAPI could not be decoded.
    Yaml(String),
    /// Probe plan generation failed.
    Probe(ProbeError),
    /// Filesystem failure.
    Io(std::io::Error),
    /// Output directory is not safe to populate.
    Output { path: PathBuf, message: String },
    /// Manifest is missing or invalid.
    Manifest { path: PathBuf, message: String },
    /// Selector matched no operation.
    UnknownSelector {
        selector: String,
        available: Vec<String>,
    },
    /// Selector matched multiple operations.
    AmbiguousSelector {
        selector: String,
        matches: Vec<String>,
    },
    /// No operations were available or selected.
    EmptySelection,
    /// A structural element lacks a verified source excerpt.
    MissingSource { pointer: String, reason: String },
    /// An operation references a missing component schema.
    DanglingRef { pointer: String, target: String },
    /// Probe steps were requested but no generated step names the operation.
    MissingProbeStep { operation: String },
    /// The signing key cannot be read.
    Signing(SigningError),
}

impl BriefError {
    /// Stable CLI error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::App(_) => "app_error",
            Self::Yaml(_) => "yaml_error",
            Self::Probe(_) => "probe_error",
            Self::Io(_) => "io_error",
            Self::Output { .. } => "output_exists",
            Self::Manifest { .. } => "invalid_briefs",
            Self::UnknownSelector { .. } | Self::AmbiguousSelector { .. } => "invalid_selector",
            Self::EmptySelection => "empty_selection",
            Self::MissingSource { .. } => "missing_brief_evidence",
            Self::DanglingRef { .. } => "dangling_ref",
            Self::MissingProbeStep { .. } => "probe_error",
            Self::Signing(err) => err.code(),
        }
    }
}

impl fmt::Display for BriefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::App(err) => write!(f, "{err}"),
            Self::Yaml(message) => write!(f, "could not decode canonical in-memory OpenAPI: {message}"),
            Self::Probe(err) => write!(f, "could not generate probe steps: {err}"),
            Self::Io(err) => write!(f, "{err}"),
            Self::Signing(err) => write!(f, "{err}"),
            Self::Output { path, message } => {
                write!(f, "cannot write port briefs to {}: {message}", path.display())
            }
            Self::Manifest { path, message } => {
                write!(f, "invalid port brief manifest at {}: {message}", path.display())
            }
            Self::UnknownSelector { selector, available } => write!(
                f,
                "unknown operation selector {selector:?}; available operations: {}",
                available.join(", ")
            ),
            Self::AmbiguousSelector { selector, matches } => write!(
                f,
                "ambiguous operation selector {selector:?}; matches: {}",
                matches.join(", ")
            ),
            Self::EmptySelection => f.write_str(
                "no operations selected for port briefs; the verified workspace has no matching route operations",
            ),
            Self::MissingSource { pointer, reason } => {
                write!(f, "cannot generate brief element {pointer}: {reason}")
            }
            Self::DanglingRef { pointer, target } => {
                write!(f, "schema reference at {pointer} names missing component {target:?}")
            }
            Self::MissingProbeStep { operation } => {
                write!(f, "probe plan generation produced no step for {operation}")
            }
        }
    }
}

impl std::error::Error for BriefError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::App(err) => Some(err),
            Self::Probe(err) => Some(err),
            Self::Io(err) => Some(err),
            Self::Signing(err) => Some(err),
            _ => None,
        }
    }
}

impl From<AppError> for BriefError {
    fn from(value: AppError) -> Self {
        Self::App(value)
    }
}

impl From<ProbeError> for BriefError {
    fn from(value: ProbeError) -> Self {
        Self::Probe(value)
    }
}
